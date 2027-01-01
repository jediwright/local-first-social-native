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

use crate::f1_device::not_own_key_op;
use crate::hive::Events;
use crate::{groups, CoreError};
use async_lock::Mutex;
use future_form::Sendable;
use futures::future::BoxFuture;
use futures::FutureExt;
use keyhive_codec::traits::{Decode as _, Encode as _};
use keyhive_content::encrypted::EncryptedContent;
use keyhive_content::store::memory::MemoryCiphertextStore;
use keyhive_core::contact_card::ContactCard;
use keyhive_core::listener::no_listener::NoListener;
use keyhive_core::principal::document::id::DocumentId;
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
use std::future::IntoFuture;
use std::sync::Arc;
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

/// What one `pull` did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Pulled {
    /// Changes new to this document.
    pub applied: usize,
    /// Changes held that this device has no key for.
    pub sealed: usize,
    /// Changes left out: their author may not write, or the content isn't
    /// the change its commit names.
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
    /// The secrets go in before the events that need them (F-1). Also returns
    /// how many events could not be applied.
    pub(crate) async fn restore(
        seed: &[u8; 32],
        secrets: Option<&[u8]>,
        events: Events,
        commits: Vec<SavedCommit>,
    ) -> Result<(Self, usize), CoreError> {
        let (hive, peer, card) = init_sendable_keyhive(groups::signer_from_seed(seed)?).await.map_err(fr)?;
        if let Some(secrets) = secrets {
            hive.import_prekey_secrets(secrets).await.map_err(fr)?;
        }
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

    /// Keyhive's public events, less this device's own prekeys: a hive makes
    /// new ones when it is built, and the old ones' secrets are imported.
    pub(crate) async fn events(&self) -> Result<Events, CoreError> {
        let all = self.hive.static_events_for_agent(self.hive.id()).await.map_err(fr)?;
        let own = self.id();
        let mut kept: Events = all.into_values().filter(|e| not_own_key_op(e, &own)).collect();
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
    /// `am` already holds was judged when it arrived, so it isn't judged again
    /// by who may write today; it is still opened, because Keyhive writes only
    /// after changes it has opened, and that memory ends with the process.
    pub(crate) async fn pull(
        &self,
        doc: DocumentId,
        am: &mut automerge::AutoCommit,
        check_author: bool,
    ) -> Result<Pulled, CoreError> {
        let mut out = Pulled::default();
        let mut changes = Vec::new();
        for item in Storage::<Sendable>::load_loose_commits(&self.storage, tree(doc)).await.map_err(fr)? {
            let head = ChangeId::new(item.payload().head());
            let author = Identifier::from_bytes(item.issuer().to_bytes()).map_err(fr)?;
            let may_write = !check_author
                || am.get_change_by_hash(&automerge::ChangeHash(*head.commit_id().as_bytes())).is_some()
                || self.hive.access_for_doc(author, doc).await.map_err(fr)?.is_some_and(|p| p >= Power::Edit);
            let content = match Sealed::decode(item.blob().as_slice()) {
                Ok(c) if may_write && c.content_ref == head => c,
                _ => {
                    out.refused += 1;
                    continue;
                }
            };
            // Opening a change also lets this device write after it.
            let Ok(opened) = self.hive.try_decrypt_content(doc, &content).await else {
                out.sealed += 1;
                continue;
            };
            match automerge::Change::from_bytes(opened.plaintext) {
                Ok(c) if change_id(&c.hash()) == head => changes.push(c),
                _ => out.refused += 1,
            }
        }
        let before = am.get_changes(&[]).len();
        am.apply_changes(changes).map_err(|e| CoreError::Automerge(e.to_string()))?;
        out.applied = am.get_changes(&[]).len() - before;
        Ok(out)
    }

    /// The ciphertext held for `doc`, as the relay holds it.
    #[cfg(test)]
    pub(crate) async fn blobs(&self, doc: DocumentId) -> Vec<Vec<u8>> {
        let items = Storage::<Sendable>::load_loose_commits(&self.storage, tree(doc)).await.unwrap();
        items.iter().map(|i| i.blob().as_slice().to_vec()).collect()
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
