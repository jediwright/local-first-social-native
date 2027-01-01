//! F-7 (frontier): one encrypted thread, synced between two devices through a
//! relay, driven from a device shell.
//!
//! A separate test identity, independent of the identity ceremony, as in F-1.
//! `f6_sync` does the syncing; this file adds what a device needs around it:
//!
//! - **State that outlives the app.** Four `f7:` rows, written together:
//!   Keyhive's public events, the encrypted commits, the thread as Automerge
//!   saves it, and which document it is. The seed and the prekey secrets never
//!   reach the store. As in F-1, each step returns them, the shell saves them,
//!   and only then does `f7_commit` write the rows.
//! - **One device starts the thread.** Two devices that each start one hold
//!   two unrelated maps, and Automerge shows only one of them. So a device
//!   starts a thread or joins one, never both, and a device that joined can't
//!   write until the starter's first change has arrived.
//! - **The network only during a sync step.** It dials, exchanges until
//!   nothing new arrives, reads, and hangs up. Every other step works offline,
//!   except that starting a thread first has to learn the relay's key.
//!
//! Without the `subduction` feature the surface is the same and every step is
//! an error, so the generated bindings don't depend on the build.

/// One step. `now` is RFC 3339 from the shell: the core reads no clock.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum F7Step {
    /// Make this device's test identity. `replace` discards an earlier one,
    /// its thread included.
    Setup { replace: bool },
    /// Start the thread. `relay` is the relay's link, `ws://host:port/#key`.
    Start { relay: String },
    /// Show this device's code, for the device that started the thread.
    Card,
    /// Let the device with this code read and write, and show the thread's
    /// code for it.
    Add { code: String },
    /// Join the thread with this code.
    Join { code: String },
    /// End a device's access, and that of anyone it let in. `device` is one of
    /// the report's `removable`. What it already has stays on it, and the
    /// others keep writing so that it can read until they have synced.
    Remove { device: String },
    /// Add a message. It is encrypted here and sent by the next sync.
    Write { name: String, text: String, now: String },
    /// Exchange everything with the relay.
    Sync { relay: String },
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct F7Message {
    pub name: String,
    pub text: String,
    pub sent_at: String,
}

/// Where this device stands, for the shell's status text. Prefixes and counts
/// only, besides the test messages themselves.
#[derive(Debug, Clone, uniffi::Record)]
pub struct F7Report {
    /// What just happened, in words.
    pub done: String,
    pub device_prefix: String,
    /// "no thread", "started" or "joined", with the document's prefix.
    pub thread: String,
    /// The devices this one may remove, each by the start of its id: the same
    /// digits its own screen shows. Empty on a device that joined.
    pub removable: Vec<String>,
    /// In the document's own order: the same on both devices once synced.
    pub messages: Vec<F7Message>,
    /// Short name for the thread's exact state; equal means identical.
    pub state: String,
    /// Changes held that this device can't open.
    pub sealed: u32,
    /// Changes left out, because their author may not write.
    pub refused: u32,
    /// Keyhive events that could not be applied when the state was reloaded.
    pub pending: u32,
    pub key_events: u32,
    pub commits: u32,
    /// How many key pairs the device's secret export holds (a count only).
    pub secret_pairs: u32,
}

/// Save `prekey_secrets` (and `device_seed`, when present), then call
/// `f7_commit`. Until then no other step runs.
#[derive(Debug, Clone, uniffi::Record)]
pub struct F7Pending {
    pub report: F7Report,
    /// Set by `Setup` only.
    pub device_seed: Option<Vec<u8>>,
    pub prekey_secrets: Vec<u8>,
    /// Set by `Card` and `Add`: the code to carry to the other device.
    pub code: Option<String>,
}

#[cfg(feature = "subduction")]
pub(crate) use on::F7Side;

#[cfg(not(feature = "subduction"))]
pub(crate) use off::F7Side;

#[cfg(not(feature = "subduction"))]
mod off {
    use super::*;
    use crate::{storage::DocStore, CoreError};

    pub(crate) enum F7Side {}

    fn off<T>() -> Result<T, CoreError> {
        Err(CoreError::Frontier("this build has no sync: build the core with LFS_FEATURES=subduction".into()))
    }

    impl F7Side {
        pub(crate) fn run(_: &mut Option<Self>, _: &dyn DocStore, _: F7Step) -> Result<F7Pending, CoreError> {
            off()
        }
        pub(crate) fn commit(_: &mut Option<Self>, _: &dyn DocStore) -> Result<(), CoreError> {
            off()
        }
        pub(crate) fn restore(_: &dyn DocStore, _: &[u8], _: &[u8]) -> Result<(Self, F7Pending), CoreError> {
            off()
        }
    }
}

#[cfg(feature = "subduction")]
mod on {
    use super::*;
    use crate::docs::{parse_rfc3339_utc, Message, ThreadsDoc};
    use crate::f1_device::{read_row, short};
    use crate::f6_sync::{Pulled, SavedCommit, SyncNode};
    use crate::hive::{self, rng};
    use crate::runtime::rt;
    use crate::storage::{self, DocStore, SyncRows};
    use crate::CoreError;
    use autosurgeon::{hydrate, reconcile};
    use automerge::{AutoCommit, ReadDoc};
    use keyhive_core::principal::document::id::DocumentId;
    use keyhive_crypto::identifier::Identifier;
    use keyline::power::Power;
    use rand::Rng as _;
    use std::collections::HashMap;
    use std::time::Duration;
    use subduction_core::peer::id::PeerId;
    use tokio::time::{sleep, timeout, Instant};

    /// The one thread. Its list is made by the device that starts it, for the
    /// same reason the document is: two lists under one name don't merge.
    const THREAD: &str = "shared";
    const CARD: &str = "lfs-device:";
    const INVITE: &str = "lfs-thread:";
    const DIAL: Duration = Duration::from_secs(8);
    const EXCHANGE: Duration = Duration::from_secs(20);
    /// How many digits of a device's id the screens show, as `short` cuts it.
    const SHOWN: usize = 13;
    const ROUND: Duration = Duration::from_millis(300);
    /// Rounds in a row with nothing new before a sync counts as finished.
    const QUIET: u32 = 3;

    fn no(msg: impl Into<String>) -> CoreError {
        CoreError::Frontier(msg.into())
    }

    fn am(e: impl std::fmt::Display) -> CoreError {
        CoreError::Automerge(e.to_string())
    }

    pub(crate) struct F7Side {
        node: SyncNode,
        messages: AutoCommit,
        /// The document, and whether this device started it.
        thread: Option<(DocumentId, bool)>,
        last: Pulled,
        pending: usize,
        staged: Option<SyncRows>,
    }

    impl F7Side {
        pub(crate) fn run(slot: &mut Option<Self>, store: &dyn DocStore, step: F7Step) -> Result<F7Pending, CoreError> {
            if let F7Step::Setup { replace } = step {
                let stored = store.read_tagged(storage::ROW_SYNC_THREAD).map_err(|e| CoreError::Storage(e.to_string()))?;
                if !replace && (slot.is_some() || stored.is_some()) {
                    return Err(no("already set up; erase it to start over"));
                }
                let mut seed = [0u8; 32];
                rng().fill_bytes(&mut seed);
                let mut side = rt().block_on(Self::fresh(&seed))?;
                let mut out = rt().block_on(side.stage("set up a new test identity".into(), None))?;
                out.device_seed = Some(seed.to_vec());
                *slot = Some(side);
                return Ok(out);
            }
            let side = slot.as_mut().ok_or_else(|| no("not set up yet"))?;
            if side.staged.is_some() {
                return Err(no("the last step was never saved; close the app and open it again"));
            }
            rt().block_on(side.step(step))
        }

        /// Write the staged rows. Call only after the secrets are saved.
        pub(crate) fn commit(slot: &mut Option<Self>, store: &dyn DocStore) -> Result<(), CoreError> {
            let side = slot.as_mut().ok_or_else(|| no("not set up yet"))?;
            let rows = side.staged.as_ref().ok_or_else(|| no("nothing to save"))?;
            store.write_sync_rows(rows).map_err(|e| CoreError::Storage(e.to_string()))?;
            side.staged = None;
            Ok(())
        }

        /// Rebuild after a launch. This too returns secrets to save: rows from
        /// before F-11 get one last new set of prekeys, which the next sync
        /// publishes. Otherwise they are the secrets that were passed in.
        pub(crate) fn restore(store: &dyn DocStore, seed: &[u8], secrets: &[u8]) -> Result<(Self, F7Pending), CoreError> {
            let seed: &[u8; 32] = seed.try_into().map_err(|_| no("a device seed is 32 bytes"))?;
            let row = |id, tag| read_row(store, id, tag);
            let keys = hive::decode_events(&row(storage::ROW_SYNC_KEYS, storage::FORMAT_KEYHIVE_DOC_EVENTS_V1)?)?;
            let commits: Vec<(Vec<u8>, Vec<u8>)> =
                bincode::deserialize(&row(storage::ROW_SYNC_COMMITS, storage::FORMAT_SUBDUCTION_COMMITS_V1)?).map_err(bc)?;
            let messages = AutoCommit::load(&row(storage::ROW_SYNC_MESSAGES, storage::FORMAT_AUTOMERGE_SAVE_V1)?).map_err(am)?;
            let thread: Option<([u8; 32], bool)> = bincode::deserialize(&row(storage::ROW_SYNC_THREAD, storage::FORMAT_SYNC_THREAD_V1)?).map_err(bc)?;
            let thread = thread.map(|(id, started)| Ok::<_, CoreError>((doc_id(id)?, started))).transpose()?;
            let commits: Vec<SavedCommit> = match thread {
                Some((doc, _)) => commits.into_iter().map(|(s, b)| (doc, s, b)).collect(),
                None => vec![],
            };
            rt().block_on(async {
                let (node, pending) = SyncNode::restore(seed, Some(secrets), keys, commits).await?;
                let mut side = Self { node, messages, thread, last: Pulled::default(), pending, staged: None };
                side.read().await?;
                let out = side.stage("reloaded what was saved".into(), None).await?;
                Ok((side, out))
            })
        }

        async fn fresh(seed: &[u8; 32]) -> Result<Self, CoreError> {
            let node = SyncNode::new(seed).await?;
            Ok(Self { node, messages: AutoCommit::new(), thread: None, last: Pulled::default(), pending: 0, staged: None })
        }

        async fn step(&mut self, step: F7Step) -> Result<F7Pending, CoreError> {
            match step {
                F7Step::Setup { .. } => unreachable!("handled by run"),
                F7Step::Start { relay } => {
                    self.free_to_begin()?;
                    let (url, peer) = relay_link(&relay)?;
                    self.dial(url, peer).await?;
                    let known = self.learn(peer).await;
                    let _ = self.node.disconnect(peer).await;
                    self.start(known?).await
                }
                F7Step::Card => {
                    let card = self.node.card().await?;
                    self.stage("made this device's code".into(), Some(format!("{CARD}{}", hex(&card)))).await
                }
                F7Step::Add { code } => {
                    let doc = match self.thread {
                        Some((doc, true)) => doc,
                        _ => return Err(no("only the device that started the thread adds others")),
                    };
                    let card = unhex(&code, CARD, "a device's code")?;
                    let who = self.node.meet(&card).await?;
                    if who == self.node.id() {
                        return Err(no("that is this device's own code"));
                    }
                    self.node.admit(who, doc, Power::Edit).await?;
                    let invite = format!("{INVITE}{}", hex(&Identifier::from(doc).to_bytes()));
                    self.stage(format!("added {}; sync to tell the relay", short(&who)), Some(invite)).await
                }
                F7Step::Join { code } => {
                    self.free_to_begin()?;
                    let id = unhex(&code, INVITE, "a thread's code")?;
                    let id = id.try_into().map_err(|_| no("that thread code is incomplete"))?;
                    self.thread = Some((doc_id(id)?, false));
                    self.stage("joined; sync to fetch the messages".into(), None).await
                }
                F7Step::Remove { device } => self.remove(&device).await,
                F7Step::Write { name, text, now } => {
                    if parse_rfc3339_utc(&now).is_none() {
                        return Err(CoreError::InvalidTimestamp(now));
                    }
                    self.write(name, text, now).await
                }
                F7Step::Sync { relay } => self.sync(&relay).await,
            }
        }

        fn free_to_begin(&self) -> Result<(), CoreError> {
            match self.thread {
                None => Ok(()),
                Some((_, true)) => Err(no("this device already started a thread")),
                Some((_, false)) => Err(no("this device already joined a thread")),
            }
        }

        /// Make the thread: its empty list, its Keyhive document, the relay as
        /// a member that may only relay. `relay` must be known to Keyhive.
        pub(crate) async fn start(&mut self, relay: Identifier) -> Result<F7Pending, CoreError> {
            self.free_to_begin()?;
            let empty = ThreadsDoc { threads: HashMap::from([(THREAD.into(), vec![])]) };
            reconcile(&mut self.messages, &empty).map_err(am)?;
            let doc = self.node.share(&mut self.messages).await?;
            self.node.admit(relay, doc, Power::Relay).await?;
            self.node.push(doc, &mut self.messages).await?;
            self.thread = Some((doc, true));
            self.stage("started the thread; sync to send it".into(), None).await
        }

        async fn write(&mut self, name: String, text: String, now: String) -> Result<F7Pending, CoreError> {
            let (doc, _) = self.thread.ok_or_else(|| no("no thread yet: start one, or join one"))?;
            if !self.arrived() {
                return Err(no("the thread hasn't arrived yet: sync first"));
            }
            if self.node.was_removed(doc).await? {
                return Err(no("this device was removed from the thread"));
            }
            let mut all: ThreadsDoc = hydrate(&self.messages).map_err(am)?;
            let list = all.threads.get_mut(THREAD).ok_or_else(|| no("the thread has no message list"))?;
            let mut id = [0u8; 16];
            rng().fill_bytes(&mut id);
            list.push(Message { message_id: hex(&id), sender_id: name, sent_at: now, content: text, ..Default::default() });
            let before = self.messages.save();
            reconcile(&mut self.messages, &all).map_err(am)?;
            // A message that couldn't be encrypted must not stay in the thread:
            // it could never be sent, nor could anything after it.
            if let Err(e) = self.node.push(doc, &mut self.messages).await {
                self.messages = AutoCommit::load(&before).map_err(am)?;
                return Err(e);
            }
            self.stage("wrote a message; sync to send it".into(), None).await
        }

        /// Whether the starter's first change is here.
        fn arrived(&self) -> bool {
            matches!(self.messages.get(automerge::ROOT, "threads"), Ok(Some(_)))
        }

        async fn sync(&mut self, link: &str) -> Result<F7Pending, CoreError> {
            let (doc, _) = self.thread.ok_or_else(|| no("no thread yet: start one, or join one"))?;
            let (url, peer) = relay_link(link)?;
            let began = Instant::now();
            let had = self.count();
            self.dial(url, peer).await?;
            let result = self.exchange(peer, doc).await;
            let _ = self.node.disconnect(peer).await;
            let accepted = result?;
            let got = self.count().saturating_sub(had);
            let done = if !accepted && self.node.was_removed(doc).await? {
                "this device was removed from the thread: it keeps what it has and gets nothing new".into()
            } else if !accepted {
                "reached the relay, but it didn't share the thread: has the other device added this one, and synced?".into()
            } else {
                format!("synced in {} ms, {got} new message(s)", began.elapsed().as_millis())
            };
            self.stage(done, None).await
        }

        async fn dial(&self, url: &str, peer: PeerId) -> Result<(), CoreError> {
            match timeout(DIAL, self.node.connect(url, peer)).await {
                Ok(Ok(())) => Ok(()),
                Ok(Err(e)) => Err(no(format!("couldn't reach the relay at {url}: {e}"))),
                Err(_) => Err(no(format!("couldn't reach the relay at {url}: no answer in {} s", DIAL.as_secs()))),
            }
        }

        /// Keyhive must know the relay's key before it can be a member. The
        /// relay sends it once connected.
        async fn learn(&self, peer: PeerId) -> Result<Identifier, CoreError> {
            let id = Identifier::from_bytes(*peer.as_bytes()).map_err(|_| no("the relay link's key isn't a key"))?;
            let start = Instant::now();
            while !self.node.hive.has_agent(id).await.map_err(|e| no(format!("{e:?}")))? {
                if start.elapsed() > EXCHANGE {
                    return Err(no("the relay connected but never sent its key"));
                }
                sleep(Duration::from_millis(50)).await;
            }
            Ok(id)
        }

        /// Trade key events and ciphertext until several rounds bring nothing
        /// new. Key events travel on their own and the relay judges the
        /// ciphertext by them, so an early refusal can turn into a yes.
        async fn exchange(&mut self, peer: PeerId, doc: DocumentId) -> Result<bool, CoreError> {
            let start = Instant::now();
            let (mut seen, mut quiet) = (None, 0);
            loop {
                self.node.sync_keys(peer).await?;
                let accepted = self.node.sync_doc(peer, doc).await?;
                self.read().await?;
                let now = (accepted, self.node.events().await?.len(), self.node.commits(doc).await?.len(), self.last.sealed);
                quiet = if seen == Some(now) { quiet + 1 } else { 0 };
                seen = Some(now);
                // Not accepted, or something still sealed: keep trying longer,
                // because the keys may be on their way.
                let settled = accepted && self.last.sealed == 0;
                if quiet >= if settled { QUIET } else { 4 * QUIET } || start.elapsed() > EXCHANGE {
                    return Ok(accepted);
                }
                sleep(ROUND).await;
            }
        }

        /// Open and apply what is held.
        async fn read(&mut self) -> Result<(), CoreError> {
            if let Some((doc, _)) = self.thread {
                self.last = self.node.pull(doc, &mut self.messages, true).await?;
            }
            Ok(())
        }

        fn list(&self) -> Vec<Message> {
            let all: ThreadsDoc = hydrate(&self.messages).unwrap_or_default();
            all.threads.get(THREAD).cloned().unwrap_or_default()
        }

        fn count(&self) -> usize {
            self.list().len()
        }

        async fn stage(&mut self, done: String, code: Option<String>) -> Result<F7Pending, CoreError> {
            let commits = match self.thread {
                Some((doc, _)) => self.node.commits(doc).await?,
                None => vec![],
            };
            let commits: Vec<(Vec<u8>, Vec<u8>)> = commits.into_iter().map(|(_, s, b)| (s, b)).collect();
            let thread = self.thread.map(|(doc, started)| (Identifier::from(doc).to_bytes(), started));
            self.staged = Some(SyncRows {
                keys: hive::encode_events(&self.node.events().await?),
                commits: bincode::serialize(&commits).map_err(bc)?,
                messages: self.messages.save(),
                thread: bincode::serialize(&thread).map_err(bc)?,
            });
            Ok(F7Pending {
                report: self.report(done).await?,
                device_seed: None,
                prekey_secrets: self.node.secrets().await,
                code,
            })
        }

        async fn report(&mut self, done: String) -> Result<F7Report, CoreError> {
            let mut heads: Vec<String> = self.messages.get_heads().iter().map(|h| h.to_string()[..8].to_string()).collect();
            heads.sort();
            Ok(F7Report {
                done,
                device_prefix: short(&self.node.id()),
                thread: match self.thread {
                    None => "no thread".into(),
                    Some((doc, true)) => format!("started {}", short(&doc)),
                    Some((doc, false)) => format!("joined {}", short(&doc)),
                },
                removable: self.others().await?.into_iter().map(|(name, _)| name).collect(),
                messages: self
                    .list()
                    .into_iter()
                    .map(|m| F7Message { name: m.sender_id, text: m.content, sent_at: m.sent_at })
                    .collect(),
                state: if heads.is_empty() { "empty".into() } else { heads.join("+") },
                sealed: self.last.sealed as u32,
                refused: self.last.refused as u32,
                pending: self.pending as u32,
                key_events: self.node.events().await?.len() as u32,
                commits: match self.thread {
                    Some((doc, _)) => self.node.commits(doc).await?.len() as u32,
                    None => 0,
                },
                secret_pairs: hive::secret_pairs(&self.node.secrets().await)?.len() as u32,
            })
        }

        /// Works offline. The thread is as `read` left it after the last sync,
        /// which is what the removal records.
        async fn remove(&mut self, device: &str) -> Result<F7Pending, CoreError> {
            let doc = match self.thread {
                Some((doc, true)) => doc,
                _ => return Err(no("only the device that started the thread removes others")),
            };
            let named: Vec<_> = self.others().await?.into_iter().filter(|(name, _)| name == device).collect();
            let [(name, who)] = named.as_slice() else {
                return Err(no("no such device in the thread"));
            };
            self.node.remove(*who, doc, &mut self.messages).await?;
            self.stage(format!("removed {name}; sync to tell the others"), None).await
        }

        /// Who else may write, on the device that can remove them; the relay
        /// may not write, so it isn't listed.
        async fn others(&self) -> Result<Vec<(String, Identifier)>, CoreError> {
            let Some((doc, true)) = self.thread else { return Ok(vec![]) };
            let (me, itself) = (self.node.id(), Identifier::from(doc));
            let all = self.node.writers(doc).await?;
            Ok(all.into_iter().filter(|who| *who != me && *who != itself).map(|who| (hex(&who.to_bytes())[..SHOWN].into(), who)).collect())
        }

        /// What the removal tests reach into.
        #[cfg(test)]
        pub(crate) fn inside(&mut self) -> (&SyncNode, DocumentId, &mut AutoCommit) {
            (&self.node, self.thread.unwrap().0, &mut self.messages)
        }

        /// `Start`, with the relay's key from its card instead of a connection.
        #[cfg(test)]
        pub(crate) async fn start_with(&mut self, relay_card: &[u8]) -> Result<F7Pending, CoreError> {
            let relay = self.node.meet(relay_card).await?;
            self.start(relay).await
        }
    }

    fn bc(e: bincode::Error) -> CoreError {
        no(e.to_string())
    }

    fn doc_id(id: [u8; 32]) -> Result<DocumentId, CoreError> {
        // Subduction's relay leaves zero-padded ids open to anyone.
        if id[16..].iter().all(|b| *b == 0) {
            return Err(no("not a thread's id"));
        }
        Ok(Identifier::from_bytes(id).map_err(|_| no("not a thread's id"))?.into())
    }

    /// `ws://host:port/#<the relay's key in hex>`. The key is part of the link
    /// so that nothing else can answer in the relay's place.
    fn relay_link(link: &str) -> Result<(&str, PeerId), CoreError> {
        let (url, key) = link.trim().split_once('#').ok_or_else(|| no("the relay link has no #key at the end"))?;
        let key: [u8; 32] = unhex(key, "", "the relay's key")?.try_into().map_err(|_| no("the relay link's key is incomplete"))?;
        Ok((url, PeerId::new(key)))
    }

    fn hex(b: &[u8]) -> String {
        b.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn unhex(code: &str, prefix: &str, what: &str) -> Result<Vec<u8>, CoreError> {
        // Copying between devices can wrap a long code.
        let code: String = code.chars().filter(|c| !c.is_whitespace()).collect();
        code.strip_prefix(prefix)
            .filter(|h| !h.is_empty() && h.len() % 2 == 0 && h.is_ascii())
            .and_then(|h| (0..h.len()).step_by(2).map(|i| u8::from_str_radix(&h[i..i + 2], 16).ok()).collect())
            .ok_or_else(|| no(format!("that isn't {what}")))
    }
}
