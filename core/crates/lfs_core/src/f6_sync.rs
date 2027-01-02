//! F-6 (frontier): one Automerge document, encrypted with Keyhive, synced
//! between two instances of the core through a Subduction relay.
//!
//! What each layer does:
//! - Automerge makes the changes. One change is one commit.
//! - Keyhive encrypts each change. Its content ref is the change's hash and
//!   its predecessors are the change's own dependencies.
//! - Subduction carries the ciphertext (`SUM` frames) and Keyhive's
//!   membership and key events (`SUK` frames) over one connection.
//!
//! Subduction moves both kinds of traffic but doesn't join them: turning a
//! change into an encrypted commit and back is this file's job
//! (`push`, `pull`).
//!
//! Nothing here touches the store. From F-7, `events` and `commits` hand out
//! what a device must keep and `restore` takes it back; `f7_device` stores it.
//! Not part of the shell API.

use crate::hive::{self, Events};
use crate::{groups, CoreError};
use async_lock::Mutex;
use future_form::Sendable;
use futures::future::BoxFuture;
use futures::FutureExt;
use keyhive_codec::traits::{Decode as _, Encode as _};
use keyhive_content::encrypted::EncryptedContent;
use keyhive_content::store::memory::MemoryCiphertextStore;
use keyhive_core::archive::Archive;
use keyhive_core::contact_card::ContactCard;
use keyhive_core::event::static_event::StaticEvent;
use keyhive_core::keyhive::Keyhive;
use keyhive_core::listener::no_listener::NoListener;
use keyhive_core::principal::document::id::DocumentId;
use keyhive_core::principal::group::id::GroupId;
use keyhive_core::principal::individual::op::KeyOp;
use keyhive_core::principal::individual::state::PrekeyState;
use keyhive_core::principal::individual::IndividualState;
use keyhive_crypto::identifier::Identifier;
use keyline::power::Power;
use nonempty::NonEmpty;
use sedimentree_core::blob::Blob;
use sedimentree_core::codec::decode::Decode;
use sedimentree_core::codec::encode::Encode;
use sedimentree_core::codec::error::{DecodeError, UnknownSchema};
use sedimentree_core::depth::CountLeadingZeroBytes;
use sedimentree_core::id::SedimentreeId;
use sedimentree_core::loose_commit::{id::CommitId, LooseCommit};
use std::collections::{BTreeMap, BTreeSet};
use std::future::IntoFuture;
use std::sync::Arc;
use std::time::Duration;
use subduction_core::authenticated::Authenticated;
use subduction_core::connection::message::{
    BatchSyncResponse, SyncMessage, TryAsBatchSyncResponse, TryAsSubscribeRequest, MESSAGE_SCHEMA,
};
use subduction_core::effects::config::Config;
use subduction_core::handler::{sync::SyncHandler, Handler};
use subduction_core::handshake::audience::Audience;
use subduction_core::peer::id::PeerId;
use subduction_core::remote_heads::{RemoteHeads, RemoteHeadsNotifier, RemoteHeadsStream};
use subduction_core::storage::{memory::MemoryStorage, traits::Storage};
use subduction_core::subduction::batch::{AddOptions, Batch, WriteSync};
use subduction_core::subduction::builder::SubductionBuilder;
use subduction_core::subduction::error::{IoError, ListenError};
use subduction_core::subduction::Subduction;
use subduction_core::timeout::call::CallTimeout;
use subduction_core::transport::message::MessageTransport;
use subduction_crypto::signed::Signed;
use subduction_crypto::signer::memory::MemorySigner;
use subduction_crypto::verified_meta::VerifiedMeta;
use subduction_keyhive::change_id::ChangeId;
use subduction_keyhive::handler::{HandlerProtocol, KeyhiveHandler};
use subduction_keyhive::policy::SubductionKeyhive;
use subduction_keyhive::refresh::RefreshOnIngest;
use subduction_keyhive::runtime::{init_sendable_keyhive, RuntimeKeyline, SendableRuntimeKeyhive};
use subduction_keyhive::{KeyhiveMessage, KeyhivePeerId, MemoryKeyhiveStorage, SyncMode, KEYHIVE_SCHEMA};
use subduction_websocket::timeout::FuturesTimerTimeout;
use subduction_websocket::tokio::client::TokioWebSocketClient;
use subduction_websocket::tokio::TokioSpawn;
use tokio::time::{sleep, timeout, Instant};

type Conn = MessageTransport<TokioWebSocketClient>;
type Policy = SubductionKeyhive<
    Sendable,
    keyhive_crypto::signer::memory::MemorySigner,
    ChangeId,
    Vec<u8>,
    MemoryCiphertextStore<ChangeId, Vec<u8>>,
    NoListener,
    crate::hive::Rng,
    RuntimeKeyline,
>;
type Effects = Config<MemoryStorage, Policy, MemorySigner, FuturesTimerTimeout, TokioSpawn>;
type Sync = SyncHandler<Sendable, Effects, Conn, CountLeadingZeroBytes>;
type Protocol = HandlerProtocol<SendableRuntimeKeyhive, MemoryKeyhiveStorage, Conn, Sendable>;
type Keys = KeyhiveHandler<Sendable, SendableRuntimeKeyhive, MemoryKeyhiveStorage, Conn, RefreshOnIngest>;
type Node = Subduction<'static, Sendable, Effects, Conn, Both, CountLeadingZeroBytes>;
type Sealed = EncryptedContent<Vec<u8>, ChangeId>;
/// The document it belongs to, its signed bytes, its ciphertext.
pub(crate) type SavedCommit = (DocumentId, Vec<u8>, Vec<u8>);

const CALL: CallTimeout = CallTimeout::TimeoutMillis(3_000);
const DIAL: Duration = Duration::from_secs(8);
/// The longest a sync goes on, and how long to wait for the relay's key.
pub(crate) const EXCHANGE: Duration = Duration::from_secs(20);
pub(crate) const ROUND: Duration = Duration::from_millis(300);
/// Rounds in a row with nothing new before a sync counts as finished.
pub(crate) const QUIET: u32 = 3;

fn fr(e: impl std::fmt::Debug) -> CoreError {
    CoreError::Frontier(crate::f1_device::scrub(&format!("{e:?}")))
}

/// A Keyhive document and its Subduction tree share one id. Subduction's
/// policy relies on that.
pub(crate) fn tree(doc: DocumentId) -> SedimentreeId {
    SedimentreeId::new(Identifier::from(doc).to_bytes())
}

fn change_id(hash: &automerge::ChangeHash) -> ChangeId {
    ChangeId::new(CommitId::new(hash.0))
}

/// Keyhive for this device. `Keyhive::generate` always makes a new set of
/// prekeys, so a launch that used it added nine key pairs to the saved secrets
/// and nine events to what every other device holds. With the device's own key
/// events and their secrets at hand, it is rebuilt from those instead and makes
/// none. Otherwise it is a new device, or its rows are from before F-11, which
/// left those events out: then it gets a new set, once.
async fn hive_for(
    seed: &[u8; 32],
    secrets: Option<&[u8]>,
    events: &Events,
) -> Result<(SendableRuntimeKeyhive, KeyhivePeerId, ContactCard), CoreError> {
    let signer = groups::signer_from_seed(seed)?;
    let me = hive::id_of(&signer);
    let mut own = Vec::new();
    for event in events {
        let op = match event {
            StaticEvent::PrekeysExpanded(op) if op.issuer() == me => KeyOp::Add(op.clone().verify().map_err(fr)?),
            StaticEvent::PrekeyRotated(op) if op.issuer() == me => KeyOp::Rotate(op.clone().verify().map_err(fr)?),
            _ => continue,
        };
        own.push(op);
    }
    let mut own = own.into_iter();
    let (Some(secrets), Some(first)) = (secrets, own.next()) else {
        let made = init_sendable_keyhive(signer).await.map_err(fr)?;
        if let Some(secrets) = secrets {
            made.0.import_prekey_secrets(secrets).await.map_err(fr)?;
        }
        return Ok(made);
    };
    let mut state = PrekeyState::new(first);
    state.extend(own);
    let archive = own_keys_archive(secrets, &IndividualState::try_from(state).map_err(fr)?)?;
    let ciphertexts = MemoryCiphertextStore::new();
    let rng = Arc::new(futures::lock::Mutex::new(hive::rng()));
    let hive: SendableRuntimeKeyhive =
        Keyhive::try_from_archive(&archive, signer, ciphertexts, NoListener, RuntimeKeyline::new(), rng).await.map_err(fr)?;
    let card = hive.get_existing_contact_card().await;
    Ok((hive, KeyhivePeerId::from_bytes(me.to_bytes()), card))
}

/// A Keyhive archive of a device's own keys and nothing else. Keyhive has no
/// constructor for one, so this writes its documented layout: the header, the
/// key pairs (which is what the secrets export is), the device's own key
/// events, then five empty lists. Decoding checks each secret against its key.
/// It is built at launch and never stored: an archive holds secrets, and the
/// store may not.
fn own_keys_archive(secrets: &[u8], own: &IndividualState) -> Result<Archive<ChangeId>, CoreError> {
    let mut bytes = Archive::<ChangeId>::MAGIC.to_vec();
    bytes.push(Archive::<ChangeId>::FORMAT);
    bytes.extend_from_slice(secrets);
    own.encode_into(&mut bytes);
    for _ in 0..5 {
        keyhive_codec::prefixed::encode_len(0, &mut bytes);
    }
    Archive::decode(&bytes).map_err(fr)
}

/// Keyhive holding `events`, running as the key `seed` for one signature or two
/// and then dropped. Its own prekeys are made up here and go nowhere. It gets
/// the certificates and public keys only: what it signs follows from those, and
/// the documents' own key changes are left to the members who can read them.
async fn hive_as(seed: &[u8; 32], events: &Events) -> Result<SendableRuntimeKeyhive, CoreError> {
    let (hive, _, _) = hive_for(seed, None, &vec![]).await?;
    let events = events.iter().filter(|e| !hive::changes_keys(e)).cloned().collect();
    match hive.ingest_unsorted_static_events(events).await.len() {
        0 => Ok(hive),
        n => Err(fr(format!("{n} key events could not be applied"))),
    }
}

/// What `hive` knows beyond `before`, less its own prekeys.
async fn news(hive: &SendableRuntimeKeyhive, before: &Events) -> Result<Events, CoreError> {
    let me = hive.id().into();
    let all = hive.static_events_for_agent(hive.id()).await.map_err(fr)?.into_values();
    Ok(all.filter(|e| !before.contains(e) && hive::prekey_issuer(e) != Some(me)).collect())
}

/// Create the Keyhive document for `am` in the name of `owner`, an identity
/// that `events` describe. A one-time key does it and is dropped, so that no
/// phone is a member of the thread by itself. Returns what to take in.
pub(crate) async fn found(
    events: &Events,
    owner: Identifier,
    am: &mut automerge::AutoCommit,
) -> Result<(DocumentId, Events), CoreError> {
    let mut seed = [0u8; 32];
    rand::Rng::fill_bytes(&mut hive::rng(), &mut seed);
    let one_time = hive_as(&seed, events).await?;
    let heads = NonEmpty::from_vec(am.get_heads().iter().map(change_id).collect()).ok_or_else(|| fr("nothing written yet"))?;
    let doc = one_time.generate_doc(vec![owner], heads).await.map_err(fr)?;
    let all: Events = one_time.static_events_for_agent(one_time.id()).await.map_err(fr)?.into_values().collect();
    Ok((doc, all.into_iter().filter(|e| !events.contains(e)).collect()))
}

/// What a backup key signs for its identity.
pub(crate) enum Backup {
    /// Add this phone to the identity.
    Link(Identifier),
    /// Remove this member from the document, and whoever it let in.
    Remove(Identifier, DocumentId),
}

/// Sign `act` with the backup key `seed` of `identity`. Returns what to take in.
pub(crate) async fn with_backup_key(
    seed: &[u8; 32],
    events: &Events,
    identity: Identifier,
    act: Backup,
) -> Result<Events, CoreError> {
    let hive = hive_as(seed, events).await?;
    let held = hive.reachable_members(GroupId::from(identity)).await.map_err(fr)?;
    if held.get(&hive.id().into()) != Some(&Power::Admin) {
        return Err(CoreError::Frontier("that isn't a backup key of this identity".into()));
    }
    match act {
        Backup::Link(phone) => hive.add_member(phone, DocumentId::from(identity), Power::Edit).await.map(|_| ()).map_err(fr)?,
        // `false`: whoever it let in goes too.
        Backup::Remove(who, from) => hive.revoke_member(who, false, from).await.map(|_| ()).map_err(fr)?,
    }
    news(&hive, events).await
}

/// What one `pull` did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Pulled {
    /// Changes new to this document.
    pub applied: usize,
    /// Changes held that this device has no key for.
    pub sealed: usize,
    /// Changes left out: their author may not write and nobody who may has
    /// built on them, or the content isn't the change its commit names.
    pub refused: usize,
}

/// One instance's sync side. Its Keyhive identity and its Subduction peer id
/// are the same key, as Subduction's policy requires.
pub(crate) struct SyncNode {
    pub hive: SendableRuntimeKeyhive,
    pub node: Arc<Node>,
    keys: Keys,
    storage: MemoryStorage,
    signer: MemorySigner,
}

impl SyncNode {
    pub(crate) async fn new(seed: &[u8; 32]) -> Result<Self, CoreError> {
        Self::restore(seed, None, vec![], vec![]).await.map(|(node, _)| node)
    }

    /// Rebuild from what `secrets`, `events` and `commits` gave out earlier.
    /// The secrets go in before the events that need them (F-1). Makes no keys,
    /// except once for rows from before F-11 (see `hive_for`). Also returns how
    /// many events could not be applied.
    pub(crate) async fn restore(
        seed: &[u8; 32],
        secrets: Option<&[u8]>,
        events: Events,
        commits: Vec<SavedCommit>,
    ) -> Result<(Self, usize), CoreError> {
        let (hive, peer, card) = hive_for(seed, secrets, &events).await?;
        let pending = hive.ingest_unsorted_static_events(events).await.len();
        let protocol: Arc<Protocol> = Arc::new(HandlerProtocol::new(
            Arc::new(Mutex::new(hive.clone())),
            MemoryKeyhiveStorage::new(),
            peer,
            card.to_bytes(),
        ));
        let storage = MemoryStorage::new();
        for (id, signed, blob) in commits {
            let signed = Signed::<LooseCommit>::try_decode(&signed).map_err(fr)?;
            // Checked again, not trusted: a row could have been altered.
            let commit = VerifiedMeta::new(signed.try_verify().map_err(fr)?, Blob::new(blob)).map_err(fr)?;
            Storage::<Sendable>::save_loose_commit(&storage, tree(id), commit).await.map_err(fr)?;
        }
        let signer = MemorySigner::from_bytes(seed);
        let (node, listener, manager, keys) = SubductionBuilder::new()
            .signer(signer.clone())
            .storage(storage.clone(), Arc::new(SubductionKeyhive::new(hive.clone())))
            .spawner(TokioSpawn)
            .timer(FuturesTimerTimeout)
            .build_composed::<Sendable, Conn, Both, _>(|sync| {
                let keys: Keys = KeyhiveHandler::new(protocol, sync.connections(), RefreshOnIngest::new());
                (Arc::new(Both { sync, keys: keys.clone() }), keys)
            });
        tokio::spawn(listener);
        tokio::spawn(manager);
        Ok((Self { hive, node, keys, storage, signer }, pending))
    }

    /// Keyhive's public events, this device's own prekeys among them: without
    /// those, `restore` has to make new ones.
    pub(crate) async fn events(&self) -> Result<Events, CoreError> {
        let all = self.hive.static_events_for_agent(self.hive.id()).await.map_err(fr)?;
        let mut kept: Events = all.into_values().collect();
        kept.sort_by_key(|e| e.encode().into_bytes());
        Ok(kept)
    }

    /// Every commit held for `doc`, ciphertext included.
    pub(crate) async fn commits(&self, doc: DocumentId) -> Result<Vec<SavedCommit>, CoreError> {
        let held = Storage::<Sendable>::load_loose_commits(&self.storage, tree(doc)).await.map_err(fr)?;
        Ok(held.iter().map(|c| (doc, c.signed().as_bytes().to_vec(), c.blob().as_slice().to_vec())).collect())
    }

    /// The device's secret keys. Never for the store.
    pub(crate) async fn secrets(&self) -> Vec<u8> {
        self.hive.export_prekey_secrets().await.to_vec()
    }

    pub(crate) fn id(&self) -> Identifier {
        self.hive.id().into()
    }

    /// Dial the relay and prove who we are. `relay` is the relay's key, known
    /// beforehand, so nothing else can answer in its place.
    pub(crate) async fn connect(&self, url: &str, relay: PeerId) -> Result<(), CoreError> {
        let uri = url.parse().map_err(fr)?;
        let (auth, listen, send, keepalive) =
            TokioWebSocketClient::new(uri, self.signer.clone(), Audience::known(relay)).await.map_err(fr)?;
        tokio::spawn(listen.into_future());
        tokio::spawn(send.into_future());
        tokio::spawn(keepalive.into_future());
        self.node.add_connection(auth.map(MessageTransport::new)).await.map_err(fr)?;
        Ok(())
    }

    /// `connect`, with an end to the waiting and words for the screen.
    pub(crate) async fn dial(&self, url: &str, relay: PeerId) -> Result<(), CoreError> {
        let no = |why: String| CoreError::Frontier(format!("couldn't reach the relay at {url}: {why}"));
        match timeout(DIAL, self.connect(url, relay)).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => Err(no(e.to_string())),
            Err(_) => Err(no(format!("no answer in {} s", DIAL.as_secs()))),
        }
    }

    /// Keyhive must know the relay's key before it can be a member. The relay
    /// sends it once connected.
    pub(crate) async fn learn(&self, relay: PeerId) -> Result<Identifier, CoreError> {
        let id = Identifier::from_bytes(*relay.as_bytes())
            .map_err(|_| CoreError::Frontier("the relay link's key isn't a key".into()))?;
        let start = Instant::now();
        while !self.hive.has_agent(id).await.map_err(fr)? {
            if start.elapsed() > EXCHANGE {
                return Err(CoreError::Frontier("the relay connected but never sent its key".into()));
            }
            sleep(Duration::from_millis(50)).await;
        }
        Ok(id)
    }

    pub(crate) async fn disconnect(&self, relay: PeerId) -> Result<(), CoreError> {
        self.node.disconnect_from_peer(&relay).await.map(|_| ()).map_err(fr)
    }

    /// Exchange Keyhive events with the relay. Returns once the round has
    /// started; its effects arrive later.
    pub(crate) async fn sync_keys(&self, relay: PeerId) -> Result<(), CoreError> {
        let peer = KeyhivePeerId::from_bytes(*relay.as_bytes());
        self.keys.protocol().sync_with_peer(&peer, SyncMode::Full).await.map(|_| ()).map_err(fr)
    }

    /// Exchange the document's ciphertext with the relay, and subscribe to
    /// what comes next. False: the relay, or our own policy, refused.
    pub(crate) async fn sync_doc(&self, relay: PeerId, doc: DocumentId) -> Result<bool, CoreError> {
        let (ok, _, errors) = self.node.sync_with_peer(&relay, tree(doc), true, CALL).await.map_err(fr)?;
        match errors.first() {
            Some((_, e)) if !ok => Err(fr(e)),
            _ => Ok(ok),
        }
    }

    pub(crate) async fn card(&self) -> Result<Vec<u8>, CoreError> {
        Ok(self.hive.generate_contact_card().await.map_err(fr)?.to_bytes())
    }

    pub(crate) async fn meet(&self, card: &[u8]) -> Result<Identifier, CoreError> {
        let card = ContactCard::from_bytes(card).map_err(fr)?;
        Ok(self.hive.receive_contact_card(&card).await.map_err(fr)?.into())
    }

    /// Create the Keyhive document for `am`, naming its current heads.
    pub(crate) async fn share(&self, am: &mut automerge::AutoCommit) -> Result<DocumentId, CoreError> {
        let heads = am.get_heads().iter().map(change_id).collect();
        let heads = NonEmpty::from_vec(heads).ok_or_else(|| fr("nothing written yet"))?;
        self.hive.generate_doc(vec![], heads).await.map_err(fr)
    }

    pub(crate) async fn admit(&self, who: Identifier, doc: DocumentId, level: Power) -> Result<(), CoreError> {
        self.hive.add_member(who, doc, level).await.map(|_| ()).map_err(fr)
    }

    /// End `who`'s access to `doc`, and the access of anyone `who` let in.
    /// The revocation names the changes `am` holds now, so that a device which
    /// loads the thread later can tell what `who` wrote while still a member.
    /// Call `pull` first. What `who` has already received stays readable there.
    pub(crate) async fn remove(
        &self,
        who: Identifier,
        doc: DocumentId,
        am: &mut automerge::AutoCommit,
    ) -> Result<(), CoreError> {
        let heads: Vec<ChangeId> = am.get_heads().iter().map(change_id).collect();
        self.hive.set_content_heads(doc, heads).await.map_err(fr)?;
        self.hive.revoke_member(who, false, doc).await.map(|_| ()).map_err(fr)
    }

    /// Everyone who may write to `doc`, whoever let them in.
    pub(crate) async fn writers(&self, doc: DocumentId) -> Result<Vec<Identifier>, CoreError> {
        let all = self.hive.reachable_members(doc).await.map_err(fr)?;
        Ok(all.into_iter().filter(|(_, can)| *can >= Power::Edit).map(|(who, _)| who).collect())
    }

    /// Everyone who reaches `subject`, a document or an identity, by any route.
    pub(crate) async fn levels(&self, subject: Identifier) -> Result<BTreeMap<Identifier, Power>, CoreError> {
        self.hive.reachable_members(GroupId::from(subject)).await.map_err(fr)
    }

    /// Who `subject` itself names as a member, each with who added them.
    pub(crate) async fn named(&self, subject: Identifier) -> Result<BTreeMap<Identifier, BTreeSet<Identifier>>, CoreError> {
        let mut out = BTreeMap::<_, BTreeSet<_>>::new();
        for d in self.hive.delegations_about(subject).await.map_err(fr)? {
            let d = (*d).clone().verify().map_err(fr)?;
            out.entry(d.payload().audience).or_default().insert(d.issuer());
        }
        Ok(out)
    }

    /// Take in events from elsewhere. All of them must apply.
    pub(crate) async fn take(&self, events: Events) -> Result<(), CoreError> {
        match self.hive.ingest_unsorted_static_events(events).await.len() {
            0 => Ok(()),
            n => Err(fr(format!("{n} key events could not be applied"))),
        }
    }

    /// Replace every prekey this device has published without holding its
    /// secret: others would lock content with it, and nobody could open that.
    /// The identity ceremony and Recover each publish one. Returns how many.
    pub(crate) async fn retire_lost_keys(&self) -> Result<usize, CoreError> {
        let held = hive::secret_pairs(&self.secrets().await)?;
        let (mut made, mut replaced) = (Vec::new(), BTreeSet::new());
        for event in self.events().await?.iter().filter(|e| hive::prekey_issuer(e) == Some(self.id())) {
            match event {
                StaticEvent::PrekeysExpanded(op) => made.push(op.clone().verify().map_err(fr)?.payload().share_key),
                StaticEvent::PrekeyRotated(op) => {
                    let op = op.clone().verify().map_err(fr)?;
                    replaced.insert(op.payload().old);
                    made.push(op.payload().new);
                }
                _ => {}
            }
        }
        let lost: Vec<_> = made.into_iter().filter(|k| !replaced.contains(k) && !held.contains_key(&k.to_bytes())).collect();
        for key in &lost {
            self.hive.rotate_prekey(*key).await.map_err(fr)?;
        }
        Ok(lost.len())
    }

    /// Change this device's key in `doc`, which also lets in members the
    /// document's keys don't cover yet. Makes a secret: save before sending.
    pub(crate) async fn renew(&self, doc: DocumentId) -> Result<(), CoreError> {
        self.hive.force_pcs_update(doc).await.map(|_| ()).map_err(fr)
    }

    /// Remove `who` from `doc`, and whoever `who` let in.
    pub(crate) async fn revoke(&self, who: Identifier, doc: DocumentId) -> Result<(), CoreError> {
        self.hive.revoke_member(who, false, doc).await.map(|_| ()).map_err(fr)
    }

    /// Whether this device may write to `doc` today, by any route.
    pub(crate) async fn can_write(&self, doc: DocumentId) -> Result<bool, CoreError> {
        Ok(self.hive.access_for_doc(self.id(), doc).await.map_err(fr)?.is_some_and(|p| p >= Power::Edit))
    }

    /// Whether this device was a member of `doc` and has learned it no longer is.
    pub(crate) async fn was_removed(&self, doc: DocumentId) -> Result<bool, CoreError> {
        Ok(self.hive.revoked_members(doc).await.map_err(fr)?.contains_key(&self.id()))
    }

    /// Encrypt every change of `am` the tree doesn't hold yet, oldest first,
    /// and add each as a commit. Returns how many. Call `pull` first: Keyhive
    /// won't encrypt after a change this device hasn't opened.
    pub(crate) async fn push(&self, doc: DocumentId, am: &mut automerge::AutoCommit) -> Result<usize, CoreError> {
        let id = tree(doc);
        let held = Storage::<Sendable>::list_commit_ids(&self.storage, id).await.map_err(fr)?;
        let mut commits = Vec::new();
        for change in am.get_changes(&[]) {
            let head = change_id(&change.hash());
            if held.contains(&head.commit_id()) {
                continue;
            }
            let deps: Vec<ChangeId> = change.deps().iter().map(change_id).collect();
            let sealed = self.hive.try_encrypt_content(doc, &head, &deps, change.raw_bytes()).await.map_err(fr)?;
            let blob = Blob::new(sealed.encrypted_content().encode().into_bytes());
            let parents = deps.iter().map(ChangeId::commit_id).collect();
            commits.push((LooseCommit::new(id, head.commit_id(), parents, blob.meta()).map_err(fr)?, blob));
        }
        let n = commits.len();
        self.node.add(id, Batch::from(commits), AddOptions { sync: WriteSync::Forward }).await.map_err(fr)?;
        Ok(n)
    }

    /// Open every commit held for `doc` and apply what is new to `am`.
    ///
    /// Subduction accepts a commit from anyone who may relay the document and
    /// leaves it to the reader to judge the author, so that check is here.
    /// `check_author: false` exists to show what happens without it. A change
    /// counts when one of these holds:
    /// - `am` already has it: it was judged when it arrived;
    /// - its author may write today;
    /// - someone who may write today built on it, or it was in the thread when
    ///   its author was removed (`remove` records that). Without this, a device
    ///   that loads the thread later would lose a removed member's messages,
    ///   and with them everything written after.
    ///
    /// Every change is opened, counted or not, because Keyhive writes only
    /// after changes it has opened, and that memory ends with the process.
    pub(crate) async fn pull(
        &self,
        doc: DocumentId,
        am: &mut automerge::AutoCommit,
        check_author: bool,
    ) -> Result<Pulled, CoreError> {
        let mut out = Pulled::default();
        let removed = !self.can_write(doc).await?;
        let mut opened = BTreeMap::new();
        let mut counts = Vec::new();
        for item in Storage::<Sendable>::load_loose_commits(&self.storage, tree(doc)).await.map_err(fr)? {
            let head = ChangeId::new(item.payload().head());
            let author = Identifier::from_bytes(item.issuer().to_bytes()).map_err(fr)?;
            let content = match Sealed::decode(item.blob().as_slice()) {
                Ok(c) if c.content_ref == head => c,
                _ => {
                    out.refused += 1;
                    continue;
                }
            };
            let Ok(envelope) = self.hive.try_decrypt_content(doc, &content).await else {
                // A removed device loses the keys at its next launch, and still
                // has the thread as it was.
                if !(removed && am.get_change_by_hash(&automerge::ChangeHash(*head.commit_id().as_bytes())).is_some()) {
                    out.sealed += 1;
                }
                continue;
            };
            let change = match automerge::Change::from_bytes(envelope.plaintext) {
                Ok(c) if change_id(&c.hash()) == head => c,
                _ => {
                    out.refused += 1;
                    continue;
                }
            };
            if !check_author
                || am.get_change_by_hash(&change.hash()).is_some()
                || self.hive.access_for_doc(author, doc).await.map_err(fr)?.is_some_and(|p| p >= Power::Edit)
            {
                counts.push(change.hash());
            }
            opened.insert(change.hash(), change);
        }
        if counts.len() < opened.len() {
            counts.extend(self.kept_at_removals(doc).await?);
        }
        // A change that counts brings everything it was built on.
        let mut changes = BTreeMap::new();
        while let Some(hash) = counts.pop() {
            if let Some(change) = opened.remove(&hash) {
                counts.extend(change.deps());
                changes.insert(hash, change);
            }
        }
        out.refused += opened.len();
        let before = am.get_changes(&[]).len();
        am.apply_changes(changes.into_values().collect::<Vec<_>>()).map_err(|e| CoreError::Automerge(e.to_string()))?;
        out.applied = am.get_changes(&[]).len() - before;
        Ok(out)
    }

    /// The thread's heads as each removal recorded them. Only a removal signed
    /// by someone who administers `doc` today is believed: a removed member can
    /// sign one too, naming whatever it likes.
    async fn kept_at_removals(&self, doc: DocumentId) -> Result<Vec<automerge::ChangeHash>, CoreError> {
        let mut heads = Vec::new();
        for event in self.hive.static_events_for_agent(self.hive.id()).await.map_err(fr)?.into_values() {
            let StaticEvent::Revoked(signed) = event else { continue };
            let removal = signed.verify().map_err(fr)?;
            let Some(kept) = removal.payload().retain.get(&Identifier::from(doc)) else { continue };
            if self.hive.access_for_doc(removal.issuer(), doc).await.map_err(fr)? == Some(Power::Admin) {
                heads.extend(kept.as_slice().iter().map(|c| automerge::ChangeHash(*c.commit_id().as_bytes())));
            }
        }
        Ok(heads)
    }

    /// The ciphertext held for `doc`, as the relay holds it.
    #[cfg(test)]
    pub(crate) async fn blobs(&self, doc: DocumentId) -> Vec<Vec<u8>> {
        let items = Storage::<Sendable>::load_loose_commits(&self.storage, tree(doc)).await.unwrap();
        items.iter().map(|i| i.blob().as_slice().to_vec()).collect()
    }

    /// Every Keyhive event this device knows, unfiltered.
    #[cfg(test)]
    pub(crate) async fn all_events(&self) -> Events {
        self.hive.static_events_for_agent(self.hive.id()).await.unwrap().into_values().collect()
    }

    /// Which of `commits` this device can open, past every check but the keys.
    #[cfg(test)]
    pub(crate) async fn opens(&self, commits: &[SavedCommit]) -> BTreeSet<automerge::ChangeHash> {
        let mut out = BTreeSet::new();
        for (doc, _, blob) in commits {
            let content = Sealed::decode(blob.as_slice()).unwrap();
            if self.hive.try_decrypt_content(*doc, &content).await.is_ok() {
                out.insert(automerge::ChangeHash(*content.content_ref.commit_id().as_bytes()));
            }
        }
        out
    }
}

// What follows joins Subduction's sync and Keyhive handlers on one connection.
// Subduction leaves that to the application; this is the shape of its own CLI
// and test node (MIT OR Apache-2.0), less the ephemeral traffic.

/// One frame: sync or Keyhive traffic, told apart by its 4-byte schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Frame {
    Sync(Box<SyncMessage>),
    Keys(KeyhiveMessage),
}

impl From<SyncMessage> for Frame {
    fn from(m: SyncMessage) -> Self {
        Self::Sync(Box::new(m))
    }
}

impl From<KeyhiveMessage> for Frame {
    fn from(m: KeyhiveMessage) -> Self {
        Self::Keys(m)
    }
}

impl TryAsBatchSyncResponse for Frame {
    fn try_as_batch_sync_response(&self) -> Option<&BatchSyncResponse> {
        match self {
            Self::Sync(m) => m.try_as_batch_sync_response(),
            Self::Keys(_) => None,
        }
    }
}

impl TryAsSubscribeRequest for Frame {
    fn try_as_subscribe_request(&self) -> Option<SedimentreeId> {
        match self {
            Self::Sync(m) => m.try_as_subscribe_request(),
            Self::Keys(_) => None,
        }
    }
}

impl Encode for Frame {
    fn encode(&self) -> Vec<u8> {
        match self {
            Self::Sync(m) => Encode::encode(m.as_ref()),
            Self::Keys(m) => m.encode(),
        }
    }
    fn encoded_size(&self) -> usize {
        match self {
            Self::Sync(m) => m.encoded_size(),
            Self::Keys(m) => m.encoded_size(),
        }
    }
}

impl Decode for Frame {
    const MIN_SIZE: usize = 8;
    fn try_decode(buf: &[u8]) -> Result<Self, DecodeError> {
        let schema: [u8; 4] = buf.get(..4).and_then(|s| s.try_into().ok()).ok_or(DecodeError::MessageTooShort {
            type_name: "Frame schema",
            need: 4,
            have: buf.len(),
        })?;
        match schema {
            MESSAGE_SCHEMA => SyncMessage::try_decode(buf).map(|m| Self::Sync(Box::new(m))),
            KEYHIVE_SCHEMA => KeyhiveMessage::try_decode(buf).map(Self::Keys),
            got => Err(UnknownSchema { got, accepted: &[MESSAGE_SCHEMA, KEYHIVE_SCHEMA] }.into()),
        }
    }
}

pub(crate) struct Both {
    sync: Arc<Sync>,
    keys: Keys,
}

impl RemoteHeadsNotifier<Sendable> for Both {
    fn notify_remote_heads(&self, id: SedimentreeId, peer: PeerId, heads: RemoteHeads) -> BoxFuture<'_, ()> {
        RemoteHeadsNotifier::<Sendable>::notify_remote_heads(self.sync.as_ref(), id, peer, heads)
    }
    fn subscribe_remote_heads(&self) -> RemoteHeadsStream {
        RemoteHeadsNotifier::<Sendable>::subscribe_remote_heads(self.sync.as_ref())
    }
    fn close_remote_heads(&self) {
        RemoteHeadsNotifier::<Sendable>::close_remote_heads(self.sync.as_ref());
    }
}

impl Handler<Sendable, Conn> for Both {
    type Message = Frame;
    type HandlerError = ListenError<Sendable, MemoryStorage, Conn, Frame>;

    fn handle<'a>(
        &'a self,
        conn: &'a Authenticated<Conn, Sendable>,
        message: Frame,
    ) -> BoxFuture<'a, Result<(), Self::HandlerError>> {
        async move {
            match message {
                Frame::Sync(m) => {
                    Handler::<Sendable, Conn>::handle(self.sync.as_ref(), conn, *m).await.map_err(rewrap)
                }
                // A bad Keyhive frame is dropped; it doesn't end the connection.
                Frame::Keys(m) => {
                    let _ = Handler::<Sendable, Conn>::handle(&self.keys, conn, m).await;
                    Ok(())
                }
            }
        }
        .boxed()
    }

    fn on_peer_connect(&self, peer: PeerId) -> BoxFuture<'_, ()> {
        async move {
            Handler::<Sendable, Conn>::on_peer_connect(self.sync.as_ref(), peer).await;
            Handler::<Sendable, Conn>::on_peer_connect(&self.keys, peer).await;
        }
        .boxed()
    }

    fn on_connection_ready<'a>(&'a self, conn: &'a Authenticated<Conn, Sendable>) -> Option<BoxFuture<'a, ()>> {
        Handler::<Sendable, Conn>::on_connection_ready(&self.keys, conn)
    }

    fn on_peer_disconnect(&self, peer: PeerId) -> BoxFuture<'_, ()> {
        async move {
            Handler::<Sendable, Conn>::on_peer_disconnect(self.sync.as_ref(), peer).await;
            Handler::<Sendable, Conn>::on_peer_disconnect(&self.keys, peer).await;
        }
        .boxed()
    }
}

fn rewrap(
    err: ListenError<Sendable, MemoryStorage, Conn, SyncMessage>,
) -> ListenError<Sendable, MemoryStorage, Conn, Frame> {
    match err {
        ListenError::IoError(io) => ListenError::IoError(match io {
            IoError::Storage(e) => IoError::Storage(e),
            IoError::StorageInterrupted => IoError::StorageInterrupted,
            IoError::Load(e) => IoError::Load(e),
            IoError::ConnSend(e) => IoError::ConnSend(e),
            IoError::ConnRecv(e) => IoError::ConnRecv(e),
            IoError::ConnCall(e) => IoError::ConnCall(e),
            IoError::BlobMismatch(e) => IoError::BlobMismatch(e),
        }),
        ListenError::TrySendError => ListenError::TrySendError,
    }
}
