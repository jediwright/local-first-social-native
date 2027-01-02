//! Step 6 (frontier): encrypted threads synced under the person's own identity,
//! the one the ceremony made or a backup key recovered. F-7 and F-8 did this
//! with a separate test identity; their section stays until a screen uses this.
//!
//! - **Members are people.** A thread's members are identities. A phone belongs
//!   to an identity and to nothing else, so linking or removing one happens
//!   once and holds for every thread.
//! - **The identity owns its threads.** A one-time key starts each thread in the
//!   identity's name (`f6_sync::found`). Phones read, write and invite at
//!   `Edit`. The backup keys are its Admins.
//! - **One document per thread.** Messages are copied out of the app's threads
//!   document into a new one. Sharing the old one would share every thread,
//!   deleted ones included, because Automerge keeps the history.
//! - **Secrets first.** As in F-7, each step returns the device's secrets and
//!   stages its rows; the shell saves the secrets, then calls `sync_commit`.
//!   Nothing that needs a new secret is sent in the step that made it, which is
//!   why a sync can ask for another (`SyncReport::sync_again`).
//!
//! Without the `subduction` feature every step is an error, as in `f7_device`.

use crate::f7_device::F7Message;

/// One step. `now` is RFC 3339 from the shell: the core reads no clock.
/// Not `Debug`, and none of these holds a backup key: the steps that take one
/// are calls of their own.
#[derive(Clone, uniffi::Enum)]
pub enum SyncStep {
    /// Start a thread. `name` is what this phone calls it, and is never sent.
    /// With `copy_from`, the id of a stored threads document, the thread starts
    /// with the messages that document holds under `name`; the document itself
    /// isn't changed. Only one phone should do this: two make two threads.
    Start { name: String, copy_from: Option<String>, relay: String },
    /// Show this person's code, for someone who will invite them.
    MyCode,
    /// Let the person with this code into a thread, with all their phones, and
    /// show the thread's code for them. `name` stays on this phone.
    Invite { thread: String, code: String, name: String },
    /// Join a thread with its code. `name` is what this phone calls it.
    Join { code: String, name: String },
    /// Show the code for a new phone of this same person.
    LinkCode,
    /// Remove a person this phone invited.
    RemovePerson { thread: String, person: String },
    /// Add a message. It is encrypted here and sent by the next sync.
    Write { thread: String, sender: String, text: String, now: String },
    /// Exchange everything with the relay, for every thread.
    Sync { relay: String },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SyncPhone {
    /// The start of its id, as its own screen shows it.
    pub id: String,
    pub is_this: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SyncPerson {
    pub id: String,
    /// What this phone calls them; empty when it wasn't told.
    pub name: String,
    pub is_me: bool,
    /// This phone may remove them. Otherwise it takes a backup key.
    pub removable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum SyncStanding {
    /// Joined, and its first messages haven't arrived.
    Waiting,
    Member,
    /// Was in the thread and no longer is. It keeps what it has.
    Removed,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct SyncThread {
    pub name: String,
    pub id: String,
    pub standing: SyncStanding,
    pub people: Vec<SyncPerson>,
    /// In the document's own order: the same everywhere once synced.
    pub messages: Vec<F7Message>,
    /// Short name for the thread's exact state; equal means identical.
    pub state: String,
    /// Changes held that this phone can't open.
    pub sealed: u32,
    /// Changes left out, because their author may not write.
    pub refused: u32,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct SyncReport {
    /// What just happened, in words.
    pub done: String,
    pub phone: String,
    pub identity: String,
    /// This person's phones. The backup keys aren't listed.
    pub phones: Vec<SyncPhone>,
    pub threads: Vec<SyncThread>,
    /// After a removal: who lost a thread with it, because the removed phone or
    /// person had let them in. Invite them again.
    pub invite_again: Vec<String>,
    /// There is something to send that waited for its secrets to be saved.
    pub sync_again: bool,
    /// Events that could not be applied when the state was reloaded.
    pub pending: u32,
}

/// Save `prekey_secrets` (and `device_seed`, when present), then call
/// `sync_commit`. Until then no other step runs.
#[derive(Clone, uniffi::Record)]
pub struct SyncPending {
    pub report: SyncReport,
    /// Set by `sync_link` only: this phone's new key.
    pub device_seed: Option<Vec<u8>>,
    pub prekey_secrets: Vec<u8>,
    /// Set by `MyCode`, `Invite` and `LinkCode`: the code to carry over.
    pub code: Option<String>,
}

#[cfg(feature = "subduction")]
pub(crate) use on::IdentitySync;

#[cfg(not(feature = "subduction"))]
pub(crate) use off::IdentitySync;

#[cfg(not(feature = "subduction"))]
mod off {
    use super::*;
    use crate::{storage::DocStore, CoreError};

    pub(crate) enum IdentitySync {}

    fn off<T>() -> Result<T, CoreError> {
        Err(CoreError::Frontier("this build has no sync: build the core with LFS_FEATURES=subduction".into()))
    }

    impl IdentitySync {
        pub(crate) fn open(_: &dyn DocStore, _: &[u8], _: Option<&[u8]>) -> Result<(Self, SyncPending), CoreError> {
            off()
        }
        pub(crate) fn link(_: &dyn DocStore, _: &str, _: &[u8]) -> Result<(Self, SyncPending), CoreError> {
            off()
        }
        pub(crate) fn run(_: &mut Option<Self>, _: &dyn DocStore, _: SyncStep) -> Result<SyncPending, CoreError> {
            off()
        }
        pub(crate) fn remove_phone(_: &mut Option<Self>, _: &str, _: &[u8]) -> Result<SyncPending, CoreError> {
            off()
        }
        pub(crate) fn remove_person(_: &mut Option<Self>, _: &str, _: &str, _: &[u8]) -> Result<SyncPending, CoreError> {
            off()
        }
        pub(crate) fn commit(_: &mut Option<Self>, _: &dyn DocStore) -> Result<(), CoreError> {
            off()
        }
    }
}

#[cfg(feature = "subduction")]
mod on {
    use super::*;
    use crate::ceremony::{IDENTITY_KEYOPS_ROW_ID, IDENTITY_ROW_ID};
    use crate::docs::{parse_rfc3339_utc, Message, ThreadsDoc};
    use crate::f1_device::{read_row, short};
    use crate::f6_sync::{self, Backup, Pulled, SavedCommit, SyncNode, EXCHANGE, QUIET, ROUND};
    use crate::f7_device::{am, bc, doc_id, hex, no, relay_link, unhex, SHOWN};
    use crate::groups::signer_from_seed;
    use crate::hive::{self, rng, Events};
    use crate::runtime::rt;
    use crate::storage::{self, DocStore, IdentitySyncRows};
    use crate::CoreError;
    use autosurgeon::{hydrate, reconcile};
    use automerge::{transaction::CommitOptions, AutoCommit, ReadDoc};
    use keyhive_core::principal::document::id::DocumentId;
    use keyhive_crypto::identifier::Identifier;
    use keyline::power::Power;
    use rand::Rng as _;
    use std::collections::{BTreeMap, BTreeSet, HashMap};
    use subduction_core::peer::id::PeerId;
    use tokio::time::{sleep, Instant};

    /// The key of the one message list in a thread's document. Fixed, because a
    /// name here would tell the others what this phone calls the thread.
    const LIST: &str = "shared";
    const PERSON: &str = "lfs-person:";
    const INVITE: &str = "lfs-thread:";
    const LINK: &str = "lfs-link:";

    type Id = [u8; 32];
    type Names = BTreeMap<Identifier, String>;
    /// A thread's name, its document, and the names of the people in it.
    type SavedThread = (String, Id, Vec<(Id, String)>);

    struct Thread {
        name: String,
        doc: DocumentId,
        names: Names,
        messages: AutoCommit,
        last: Pulled,
    }

    impl Thread {
        fn new(name: String, doc: DocumentId) -> Self {
            Self { name, doc, names: Names::new(), messages: AutoCommit::new(), last: Pulled::default() }
        }

        fn load((name, doc, names): SavedThread) -> Result<Self, CoreError> {
            let names = names.into_iter().map(|(id, n)| Ok((Identifier::from(doc_id(id)?), n))).collect::<Result<_, CoreError>>()?;
            Ok(Self { names, ..Self::new(name, doc_id(doc)?) })
        }

        fn saved(&self) -> SavedThread {
            (self.name.clone(), self.key(), self.names.iter().map(|(id, n)| (id.to_bytes(), n.clone())).collect())
        }

        fn key(&self) -> Id {
            Identifier::from(self.doc).to_bytes()
        }

        fn arrived(&self) -> bool {
            matches!(self.messages.get(automerge::ROOT, "threads"), Ok(Some(_)))
        }

        fn list(&self) -> Vec<Message> {
            let all: ThreadsDoc = hydrate(&self.messages).unwrap_or_default();
            all.threads.get(LIST).cloned().unwrap_or_default()
        }
    }

    pub(crate) struct IdentitySync {
        node: SyncNode,
        identity: Identifier,
        threads: Vec<Thread>,
        /// Every public event this phone has held. Keyhive hands out only what
        /// still bears on a device, so after a removal it leaves out the keys
        /// and certificates of whoever went, and the thread's key changes can't
        /// be replayed without those at the next launch.
        known: Events,
        pending: usize,
        staged: Option<IdentitySyncRows>,
    }

    fn st(e: rusqlite::Error) -> CoreError {
        CoreError::Storage(e.to_string())
    }

    fn seed_of(bytes: &[u8]) -> Result<&[u8; 32], CoreError> {
        bytes.try_into().map_err(|_| no("a key is 32 bytes"))
    }

    fn shown(id: &Identifier) -> String {
        hex(&id.to_bytes())[..SHOWN].into()
    }

    fn a_name(name: String) -> Result<String, CoreError> {
        match name.trim() {
            "" => Err(no("it needs a name")),
            n => Ok(n.into()),
        }
    }

    /// The identity in a code from another phone: what it says about one
    /// identity, and nothing else that may be in there.
    fn introduced(bytes: &[u8]) -> Result<(Identifier, Events), CoreError> {
        let events = hive::decode_events(bytes)?;
        let id = hive::root_subject(&events)?;
        let (mut keys, certificates) = hive::about(&events, id)?;
        keys.extend(certificates);
        Ok((id, keys))
    }

    impl IdentitySync {
        /// Open what this phone holds, after a launch or for the first time. The
        /// seed is the phone's own, as the ceremony, Recover or `link` gave it;
        /// `secrets` are the last ones a step returned, or none yet.
        pub(crate) fn open(store: &dyn DocStore, seed: &[u8], secrets: Option<&[u8]>) -> Result<(Self, SyncPending), CoreError> {
            let seed = seed_of(seed)?;
            let mut events = hive::decode_events(&read_row(store, IDENTITY_KEYOPS_ROW_ID, storage::FORMAT_KEYHIVE_STATIC_EVENTS_V1)?)?;
            let certificates = hive::decode_events(&read_row(store, IDENTITY_ROW_ID, storage::FORMAT_KEYHIVE_STATIC_DELEGATIONS_V1)?)?;
            let identity = hive::root_subject(&certificates)?;
            events.extend(certificates);
            let (mut threads, mut commits) = (vec![], Vec::<SavedCommit>::new());
            if store.read_tagged(storage::ROW_IDENTITY_SYNC_THREADS).map_err(st)?.is_some() {
                // Recover may have rewritten the identity's own rows since: both count.
                events.extend(hive::decode_events(&read_row(store, storage::ROW_IDENTITY_SYNC_KEYS, storage::FORMAT_KEYHIVE_DOC_EVENTS_V1)?)?);
                let saved: Vec<SavedThread> =
                    bincode::deserialize(&read_row(store, storage::ROW_IDENTITY_SYNC_THREADS, storage::FORMAT_SYNC_THREADS_V1)?).map_err(bc)?;
                for saved in saved {
                    let mut t = Thread::load(saved)?;
                    let (held, messages) = storage::identity_sync_rows_of(&hex(&t.key()));
                    let held: Vec<(Vec<u8>, Vec<u8>)> =
                        bincode::deserialize(&read_row(store, &held, storage::FORMAT_SUBDUCTION_COMMITS_V1)?).map_err(bc)?;
                    commits.extend(held.into_iter().map(|(s, b)| (t.doc, s, b)));
                    t.messages = AutoCommit::load(&read_row(store, &messages, storage::FORMAT_AUTOMERGE_SAVE_V1)?).map_err(am)?;
                    threads.push(t);
                }
            }
            hive::settle(&mut events);
            // Also true of a phone that was removed: it opens, and says so.
            let me = hive::id_of(&signer_from_seed(seed)?);
            if !hive::delegations(&hive::certificates_in(&events, identity)?)?.iter().any(|d| d.payload().audience == me) {
                return Err(no("this phone isn't part of the identity stored here"));
            }
            rt().block_on(async {
                let (node, pending) = SyncNode::restore(seed, secrets, events.clone(), commits).await?;
                let mut side = Self { node, identity, threads, known: events, pending, staged: None };
                let fresh = side.node.retire_lost_keys().await?;
                side.read().await?;
                let done = if fresh > 0 { "ready to sync: this phone made its keys" } else { "reloaded what was saved" };
                let out = side.stage(done.into(), None, vec![], false).await?;
                Ok((side, out))
            })
        }

        /// Make this a phone of the person whose phone showed `code`, with one of
        /// their backup keys. For a phone that has no identity yet.
        pub(crate) fn link(store: &dyn DocStore, code: &str, backup_key: &[u8]) -> Result<(Self, SyncPending), CoreError> {
            if store.read_tagged(IDENTITY_ROW_ID).map_err(st)?.is_some() {
                return Err(CoreError::IdentityAlreadyEnrolled);
            }
            let backup_key = seed_of(backup_key)?;
            let (identity, events, threads): (Id, Vec<u8>, Vec<SavedThread>) =
                bincode::deserialize(&unhex(code, LINK, "a code for a new phone")?).map_err(|_| no("that code is incomplete"))?;
            let (identity, events) = (Identifier::from(doc_id(identity)?), hive::decode_events(&events)?);
            let threads = threads.into_iter().map(Thread::load).collect::<Result<Vec<_>, _>>()?;
            let mut seed = [0u8; 32];
            rng().fill_bytes(&mut seed);
            rt().block_on(async {
                let node = SyncNode::new(&seed).await?;
                let mut known = node.events().await?;
                known.extend(events.iter().cloned());
                let added = f6_sync::with_backup_key(backup_key, &known, identity, Backup::Link(node.id())).await?;
                known.extend(added);
                node.take(known.clone()).await?;
                let mut side = Self { node, identity, threads, known, pending: 0, staged: None };
                let mut out = side.stage("linked this phone; sync here, then on the other phone".into(), None, vec![], false).await?;
                out.device_seed = Some(seed.to_vec());
                Ok((side, out))
            })
        }

        pub(crate) fn run(slot: &mut Option<Self>, store: &dyn DocStore, step: SyncStep) -> Result<SyncPending, CoreError> {
            let side = Self::ready(slot)?;
            let out = rt().block_on(async {
                match step {
                    SyncStep::Start { name, copy_from, relay } => {
                        let name = side.new_name(name)?;
                        let messages = match copy_from {
                            Some(row) => stored_messages(store, &row, &name)?,
                            None => vec![],
                        };
                        let (url, peer) = relay_link(&relay)?;
                        side.node.dial(url, peer).await?;
                        let known = side.node.learn(peer).await;
                        let _ = side.node.disconnect(peer).await;
                        side.start(name, messages, known?).await
                    }
                    SyncStep::MyCode => {
                        let code = format!("{PERSON}{}", hex(&side.introduction().await?));
                        side.stage("made your code".into(), Some(code), vec![], false).await
                    }
                    SyncStep::LinkCode => {
                        let threads: Vec<SavedThread> = side.threads.iter().map(Thread::saved).collect();
                        // The threads' certificates go along: by them the new
                        // phone can tell that the relay may hear of its identity.
                        side.learned().await?;
                        let events: Events = side.known.iter().filter(|e| !hive::changes_keys(e)).cloned().collect();
                        let code = bincode::serialize(&(side.identity.to_bytes(), hive::encode_events(&events), threads)).map_err(bc)?;
                        side.stage("made the code for your new phone".into(), Some(format!("{LINK}{}", hex(&code))), vec![], false).await
                    }
                    SyncStep::Invite { thread, code, name } => side.invite(&thread, &code, name).await,
                    SyncStep::Join { code, name } => {
                        let name = side.new_name(name)?;
                        let id = unhex(&code, INVITE, "a thread's code")?;
                        let doc = doc_id(id.try_into().map_err(|_| no("that thread code is incomplete"))?)?;
                        if side.threads.iter().any(|t| t.doc == doc) {
                            return Err(no("this phone already has that thread"));
                        }
                        side.threads.push(Thread::new(name, doc));
                        side.stage("joined; sync to fetch the messages".into(), None, vec![], false).await
                    }
                    SyncStep::Write { thread, sender, text, now } => {
                        if parse_rfc3339_utc(&now).is_none() {
                            return Err(CoreError::InvalidTimestamp(now));
                        }
                        side.write(&thread, sender, text, now).await
                    }
                    SyncStep::Sync { relay } => side.sync(&relay).await,
                    SyncStep::RemovePerson { thread, person } => {
                        let t = side.member_of(&thread).await?;
                        let doc = side.threads[t].doc;
                        let (who, name, mine) = side.person(t, &person).await?;
                        if !mine {
                            return Err(no("another phone invited them: removing them takes a backup key"));
                        }
                        let before = side.everyone().await?;
                        side.node.revoke(who, doc).await?;
                        side.removed(who, &[doc], name, before).await
                    }
                }
            });
            Self::settle(slot, out)
        }

        /// Remove one of this person's phones from the identity, and with it from
        /// every thread.
        pub(crate) fn remove_phone(slot: &mut Option<Self>, phone: &str, backup_key: &[u8]) -> Result<SyncPending, CoreError> {
            let side = Self::ready(slot)?;
            let identity = side.identity;
            let out = rt().block_on(async {
                if phone == shown(&side.node.id()) {
                    return Err(no("remove this phone from another of your phones"));
                }
                let phones = side.phones().await?;
                let found: Vec<_> = phones.into_iter().filter(|p| shown(p) == phone).collect();
                let [who] = found.as_slice() else { return Err(no("no such phone in this identity")) };
                let before = side.everyone().await?;
                side.with_key(backup_key, Backup::Remove(*who, identity.into())).await?;
                let mut from = vec![DocumentId::from(identity)];
                from.extend(side.threads.iter().map(|t| t.doc));
                side.removed(*who, &from, format!("phone {phone}"), before).await
            });
            Self::settle(slot, out)
        }

        /// Remove a person from one thread, whoever invited them.
        pub(crate) fn remove_person(slot: &mut Option<Self>, thread: &str, person: &str, backup_key: &[u8]) -> Result<SyncPending, CoreError> {
            let side = Self::ready(slot)?;
            let out = rt().block_on(async {
                let t = side.member_of(thread).await?;
                let doc = side.threads[t].doc;
                let (who, name, _) = side.person(t, person).await?;
                let before = side.everyone().await?;
                side.with_key(backup_key, Backup::Remove(who, doc)).await?;
                side.removed(who, &[doc], name, before).await
            });
            Self::settle(slot, out)
        }

        /// Write the staged rows. Call only after the secrets are saved.
        pub(crate) fn commit(slot: &mut Option<Self>, store: &dyn DocStore) -> Result<(), CoreError> {
            let side = slot.as_mut().ok_or_else(|| no("sync isn't open yet"))?;
            let rows = side.staged.as_ref().ok_or_else(|| no("nothing to save"))?;
            store.write_identity_sync_rows(rows).map_err(st)?;
            side.staged = None;
            Ok(())
        }

        fn ready(slot: &mut Option<Self>) -> Result<&mut Self, CoreError> {
            let side = slot.as_mut().ok_or_else(|| no("sync isn't open yet"))?;
            if side.staged.is_some() {
                return Err(no("the last step was never saved; close the app and open it again"));
            }
            Ok(side)
        }

        /// A removal that was signed and then failed its check must not be built
        /// on: what is in memory goes, and the next open reads the store.
        fn settle(slot: &mut Option<Self>, out: Result<SyncPending, CoreError>) -> Result<SyncPending, CoreError> {
            if matches!(out, Err(CoreError::Membership(_))) {
                *slot = None;
            }
            out
        }

        fn new_name(&self, name: String) -> Result<String, CoreError> {
            let name = a_name(name)?;
            match self.threads.iter().any(|t| t.name == name) {
                true => Err(no(format!("there is already a synced thread called {name}"))),
                false => Ok(name),
            }
        }

        fn index(&self, name: &str) -> Result<usize, CoreError> {
            self.threads.iter().position(|t| t.name == name).ok_or_else(|| no(format!("no synced thread called {name}")))
        }

        /// The thread, if this phone may write to it and has its start.
        async fn member_of(&self, name: &str) -> Result<usize, CoreError> {
            let t = self.index(name)?;
            match self.standing(&self.threads[t]).await? {
                SyncStanding::Member => Ok(t),
                SyncStanding::Waiting => Err(no("the thread hasn't arrived yet: sync first")),
                SyncStanding::Removed => Err(no("this phone is no longer in the thread")),
            }
        }

        async fn standing(&self, t: &Thread) -> Result<SyncStanding, CoreError> {
            Ok(match (t.arrived(), self.node.can_write(t.doc).await?) {
                (false, _) => SyncStanding::Waiting,
                (true, true) => SyncStanding::Member,
                (true, false) => SyncStanding::Removed,
            })
        }

        /// Add what Keyhive has now to what this phone has known.
        async fn learned(&mut self) -> Result<(), CoreError> {
            self.known.extend(self.node.events().await?);
            hive::settle(&mut self.known);
            Ok(())
        }

        /// What others need to know about this identity.
        async fn introduction(&mut self) -> Result<Vec<u8>, CoreError> {
            self.learned().await?;
            let (mut keys, certificates) = hive::about(&self.known, self.identity)?;
            keys.extend(certificates);
            Ok(hive::encode_events(&keys))
        }

        pub(crate) async fn start(&mut self, name: String, messages: Vec<Message>, relay: Identifier) -> Result<SyncPending, CoreError> {
            let mut t = Thread::new(name, self.identity.into());
            reconcile(&mut t.messages, &ThreadsDoc { threads: HashMap::from([(LIST.into(), messages)]) }).map_err(am)?;
            let (_, mine) = introduced(&self.introduction().await?)?;
            let (doc, made) = f6_sync::found(&mine, self.identity, &mut t.messages).await?;
            self.node.take(made).await?;
            self.node.admit(relay, doc, Power::Relay).await?;
            self.node.push(doc, &mut t.messages).await?;
            t.doc = doc;
            let done = format!("started {} with {} message(s); sync to send it", t.name, t.list().len());
            self.threads.push(t);
            self.stage(done, None, vec![], false).await
        }

        async fn invite(&mut self, thread: &str, code: &str, name: String) -> Result<SyncPending, CoreError> {
            let t = self.member_of(thread).await?;
            let doc = self.threads[t].doc;
            let name = a_name(name)?;
            let (who, events) = introduced(&unhex(code, PERSON, "a person's code")?)?;
            if who == self.identity {
                return Err(no("that is your own code; your other phones are in every thread already"));
            }
            if self.node.named(doc.into()).await?.contains_key(&who) {
                return Err(no("they are already in the thread"));
            }
            self.node.take(events).await?;
            self.node.admit(who, doc, Power::Edit).await?;
            self.threads[t].names.insert(who, name.clone());
            let invite = format!("{INVITE}{}", hex(&self.threads[t].key()));
            self.stage(format!("invited {name}; sync to tell the relay"), Some(invite), vec![], false).await
        }

        async fn write(&mut self, thread: &str, sender: String, text: String, now: String) -> Result<SyncPending, CoreError> {
            let i = self.member_of(thread).await?;
            let t = &mut self.threads[i];
            let mut all: ThreadsDoc = hydrate(&t.messages).map_err(am)?;
            let list = all.threads.get_mut(LIST).ok_or_else(|| no("the thread has no message list"))?;
            let mut id = [0u8; 16];
            rng().fill_bytes(&mut id);
            list.push(Message { message_id: hex(&id), sender_id: sender, sent_at: now, content: text, ..Default::default() });
            let before = t.messages.save();
            reconcile(&mut t.messages, &all).map_err(am)?;
            // As in F-7: a message that couldn't be encrypted must not stay.
            if let Err(e) = self.node.push(t.doc, &mut t.messages).await {
                t.messages = AutoCommit::load(&before).map_err(am)?;
                return Err(e);
            }
            self.stage("wrote a message; sync to send it".into(), None, vec![], false).await
        }

        async fn sync(&mut self, link: &str) -> Result<SyncPending, CoreError> {
            if self.threads.is_empty() {
                return Err(no("no thread yet: start one, or join one"));
            }
            let (url, peer) = relay_link(link)?;
            let began = Instant::now();
            let had = self.count();
            let before = self.readers().await?;
            self.node.dial(url, peer).await?;
            let result = self.exchange(peer).await;
            let _ = self.node.disconnect(peer).await;
            let refused = result?;
            // Someone new is in, by way of an identity: a phone that was linked.
            // Keyhive gives it the keys when a member next changes theirs. That
            // makes a secret, so it goes out with the next sync.
            let (after, mut again) = (self.readers().await?, false);
            for (i, t) in self.threads.iter().enumerate() {
                if !after[i].is_subset(&before[i]) && !before[i].is_empty() && self.node.can_write(t.doc).await? && t.arrived() {
                    self.node.renew(t.doc).await?;
                    again = true;
                }
            }
            let mut done = format!("synced in {} ms, {} new message(s)", began.elapsed().as_millis(), self.count().saturating_sub(had));
            let asked = refused.clone();
            for doc in refused {
                let t = self.threads.iter().find(|t| t.doc == doc).expect("one of ours");
                done += &match self.standing(t).await? {
                    SyncStanding::Removed => format!("; this phone is no longer in {}, and keeps what it has", t.name),
                    _ => format!("; the relay didn't share {}: has the other phone synced?", t.name),
                };
            }
            for t in self.threads.iter().filter(|t| !t.arrived() && !asked.contains(&t.doc)) {
                done += &format!("; {} hasn't arrived yet: sync on a phone that has it, then here again", t.name);
            }
            if again {
                done += "; someone new is in, so sync once more to let them read";
            }
            self.stage(done, None, vec![], again).await
        }

        /// As in F-7, for every thread. Returns those the relay refused.
        async fn exchange(&mut self, peer: PeerId) -> Result<Vec<DocumentId>, CoreError> {
            let start = Instant::now();
            let (mut seen, mut quiet) = (None, 0);
            loop {
                self.node.sync_keys(peer).await?;
                let (mut refused, mut commits) = (vec![], 0);
                for t in &self.threads {
                    if !self.node.sync_doc(peer, t.doc).await? {
                        refused.push(t.doc);
                    }
                    commits += self.node.commits(t.doc).await?.len();
                }
                self.read().await?;
                self.learned().await?;
                let sealed: usize = self.threads.iter().map(|t| t.last.sealed).sum();
                let settled = refused.is_empty() && sealed == 0;
                let now = (refused.clone(), self.known.len(), commits, sealed);
                quiet = if seen.as_ref() == Some(&now) { quiet + 1 } else { 0 };
                seen = Some(now);
                if quiet >= if settled { QUIET } else { 4 * QUIET } || start.elapsed() > EXCHANGE {
                    return Ok(refused);
                }
                sleep(ROUND).await;
            }
        }

        async fn read(&mut self) -> Result<(), CoreError> {
            for t in &mut self.threads {
                t.last = self.node.pull(t.doc, &mut t.messages, true).await?;
            }
            Ok(())
        }

        fn count(&self) -> usize {
            self.threads.iter().map(|t| t.list().len()).sum()
        }

        /// Every phone and key that may read, for each thread.
        async fn readers(&self) -> Result<Vec<BTreeSet<Identifier>>, CoreError> {
            let mut out = vec![];
            for t in &self.threads {
                let all = self.node.levels(t.doc.into()).await?;
                out.push(all.into_iter().filter(|(_, can)| *can >= Power::Read).map(|(who, _)| who).collect());
            }
            Ok(out)
        }

        async fn with_key(&mut self, key: &[u8], act: Backup) -> Result<(), CoreError> {
            self.learned().await?;
            let signed = f6_sync::with_backup_key(seed_of(key)?, &self.known, self.identity, act).await?;
            self.node.take(signed).await
        }

        /// The phones of this identity. Its backup keys are its Admins.
        async fn phones(&self) -> Result<Vec<Identifier>, CoreError> {
            let levels = self.node.levels(self.identity).await?;
            let named = self.node.named(self.identity).await?.into_keys();
            Ok(named.filter(|who| levels.get(who).is_some_and(|can| *can < Power::Admin)).collect())
        }

        /// The people a thread names, each with whether this phone let them in.
        /// Individual keys are left out: the relay, and the key that started it.
        async fn people(&self, t: &Thread) -> Result<Vec<(Identifier, bool)>, CoreError> {
            let mut out = vec![];
            for (who, added_by) in self.node.named(t.doc.into()).await? {
                if !self.node.named(who).await?.is_empty() {
                    out.push((who, added_by.len() == 1 && added_by.contains(&self.node.id())));
                }
            }
            Ok(out)
        }

        async fn person(&self, t: usize, shown_id: &str) -> Result<(Identifier, String, bool), CoreError> {
            let t = &self.threads[t];
            let found: Vec<_> = self.people(t).await?.into_iter().filter(|(who, _)| shown(who) == shown_id && *who != self.identity).collect();
            let [(who, mine)] = found.as_slice() else { return Err(no("no such person in the thread")) };
            Ok((*who, t.names.get(who).cloned().unwrap_or_else(|| shown(who)), *mine))
        }

        async fn everyone(&self) -> Result<Vec<(DocumentId, String, BTreeSet<Identifier>)>, CoreError> {
            let mut out = vec![];
            for t in &self.threads {
                out.push((t.doc, t.name.clone(), self.people(t).await?.into_iter().map(|(who, _)| who).collect()));
            }
            Ok(out)
        }

        /// After a removal is signed: check that it did what it says, close each
        /// thread it touched, and say who went with it.
        async fn removed(
            &mut self,
            who: Identifier,
            from: &[DocumentId],
            name: String,
            before: Vec<(DocumentId, String, BTreeSet<Identifier>)>,
        ) -> Result<SyncPending, CoreError> {
            for doc in from {
                if self.node.levels((*doc).into()).await?.contains_key(&who) {
                    return Err(CoreError::Membership(format!("{name} is still a member after the removal; nothing was saved")));
                }
            }
            let mut lapsed = vec![];
            let after = self.everyone().await?;
            for ((_, thread, was), (_, _, is)) in before.iter().zip(&after) {
                let t = &self.threads[self.index(thread)?];
                lapsed.extend(was.difference(is).filter(|p| **p != who).map(|p| {
                    format!("{} in {thread}", t.names.get(p).cloned().unwrap_or_else(|| shown(p)))
                }));
            }
            for t in self.threads.iter_mut().filter(|t| from.contains(&t.doc)) {
                if t.arrived() && self.node.can_write(t.doc).await? {
                    // An empty entry on top of everything held. A phone that loads
                    // the thread later trusts what a member built on, so this keeps
                    // the removed one's last words. It also changes the keys.
                    self.node.pull(t.doc, &mut t.messages, true).await?;
                    t.messages.empty_change(CommitOptions::default());
                    self.node.push(t.doc, &mut t.messages).await?;
                }
            }
            self.stage(format!("removed {name}; sync to tell the others"), None, lapsed, true).await
        }

        async fn stage(&mut self, done: String, code: Option<String>, invite_again: Vec<String>, sync_again: bool) -> Result<SyncPending, CoreError> {
            self.learned().await?;
            // The identity's own rows follow, so that a later launch or Recover
            // starts from who is in it now. A phone that was removed leaves them.
            let in_identity = self.node.levels(self.identity).await?.contains_key(&self.node.id());
            let identity = in_identity.then(|| hive::about(&self.known, self.identity)).transpose()?;
            let mut threads = vec![];
            for t in &mut self.threads {
                let commits: Vec<(Vec<u8>, Vec<u8>)> = self.node.commits(t.doc).await?.into_iter().map(|(_, s, b)| (s, b)).collect();
                threads.push((hex(&t.key()), bincode::serialize(&commits).map_err(bc)?, t.messages.save()));
            }
            self.staged = Some(IdentitySyncRows {
                identity: identity.map(|(keys, certificates)| (hive::encode_events(&keys), hive::encode_events(&certificates))),
                keys: hive::encode_events(&self.known),
                index: bincode::serialize(&self.threads.iter().map(Thread::saved).collect::<Vec<_>>()).map_err(bc)?,
                threads,
            });
            Ok(SyncPending {
                report: self.report(done, invite_again, sync_again).await?,
                device_seed: None,
                prekey_secrets: self.node.secrets().await,
                code,
            })
        }

        async fn report(&mut self, done: String, invite_again: Vec<String>, sync_again: bool) -> Result<SyncReport, CoreError> {
            let me = self.node.id();
            let phones = self.phones().await?.iter().map(|p| SyncPhone { id: shown(p), is_this: *p == me }).collect();
            let mut threads = vec![];
            for i in 0..self.threads.len() {
                let t = &self.threads[i];
                let (standing, people) = (self.standing(t).await?, self.people(t).await?);
                let t = &mut self.threads[i];
                let mut heads: Vec<String> = t.messages.get_heads().iter().map(|h| h.to_string()[..8].to_string()).collect();
                heads.sort();
                threads.push(SyncThread {
                    name: t.name.clone(),
                    id: short(&t.doc),
                    people: people
                        .into_iter()
                        .map(|(who, mine)| SyncPerson {
                            id: shown(&who),
                            name: t.names.get(&who).cloned().unwrap_or_default(),
                            is_me: who == self.identity,
                            removable: mine && who != self.identity && standing == SyncStanding::Member,
                        })
                        .collect(),
                    standing,
                    messages: t.list().into_iter().map(|m| F7Message { name: m.sender_id, text: m.content, sent_at: m.sent_at }).collect(),
                    state: if heads.is_empty() { "empty".into() } else { heads.join("+") },
                    sealed: t.last.sealed as u32,
                    refused: t.last.refused as u32,
                });
            }
            Ok(SyncReport {
                done,
                phone: shown(&me),
                identity: shown(&self.identity),
                phones,
                threads,
                invite_again,
                sync_again,
                pending: self.pending as u32,
            })
        }

        /// What the tests reach into.
        #[cfg(test)]
        pub(crate) fn inside(&self) -> (&SyncNode, Identifier, Vec<DocumentId>) {
            (&self.node, self.identity, self.threads.iter().map(|t| t.doc).collect())
        }

        /// `Start`, with the relay's key from its card instead of a connection.
        #[cfg(test)]
        pub(crate) fn start_with(&mut self, store: &dyn DocStore, name: &str, from: Option<&str>, relay_card: &[u8]) -> Result<SyncPending, CoreError> {
            let messages = from.map(|row| stored_messages(store, row, name)).transpose()?.unwrap_or_default();
            rt().block_on(async {
                let relay = self.node.meet(relay_card).await?;
                self.start(name.into(), messages, relay).await
            })
        }
    }

    /// The messages a stored threads document holds under `name`. Only reads.
    fn stored_messages(store: &dyn DocStore, row: &str, name: &str) -> Result<Vec<Message>, CoreError> {
        let bytes = read_row(store, row, storage::FORMAT_AUTOMERGE_SAVE_V1)?;
        let mut all: ThreadsDoc = hydrate(&AutoCommit::load(&bytes).map_err(am)?).map_err(am)?;
        all.threads.remove(name).ok_or_else(|| no(format!("no stored thread called {name}")))
    }
}
