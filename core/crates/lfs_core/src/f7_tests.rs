//! F-7 (frontier): the device surface, driven the way the shells drive it:
//! one step, save the secrets, commit. "Relaunch" drops the core and opens a
//! new one on the same file, with only what the shell had saved. Never compare
//! secrets with `assert_eq!`: a failure would print them.
//!
//! `f7_two_phones` needs the same relay binary as F-6 (`F6_RELAY`).

use crate::f6_sync::SyncNode;
use crate::f6_tests::{contains, files, hex, Relay};
use crate::f7_device::{F7Pending, F7Report, F7Step};
use crate::hive;
use crate::runtime::rt;
use crate::storage::{self, DocStore as _, SqliteStore};
use crate::{groups, Core, CoreError};
use keyhive_crypto::identifier::Identifier;
use std::path::Path;

const NOW: &str = "2026-12-31T00:00:00Z";

/// A device: its database, and the Keychain or Keystore beside it.
pub(crate) struct Phone {
    pub(crate) name: &'static str,
    db: String,
    pub(crate) core: Core,
    pub(crate) seed: Vec<u8>,
    pub(crate) secrets: Vec<u8>,
    /// Every secrets export so far, for the search of the store.
    exports: Vec<Vec<u8>>,
}

impl Phone {
    pub(crate) fn new(db: String, name: &'static str) -> Self {
        let core = Core::new(db.clone()).unwrap();
        let mut phone = Self { name, db, core, seed: vec![], secrets: vec![], exports: vec![] };
        phone.run(F7Step::Setup { replace: false }).unwrap();
        phone
    }

    /// What a shell does with a step's result: secrets first, then rows.
    pub(crate) fn save(&mut self, p: F7Pending) -> F7Pending {
        if let Some(seed) = &p.device_seed {
            self.seed = seed.clone();
        }
        self.secrets = p.prekey_secrets.clone();
        self.exports.push(p.prekey_secrets.clone());
        self.core.f7_commit().unwrap();
        p
    }

    pub(crate) fn run(&mut self, step: F7Step) -> Result<F7Pending, CoreError> {
        let p = self.core.f7_run(step)?;
        Ok(self.save(p))
    }

    pub(crate) fn why(&self, step: F7Step) -> String {
        self.core.f7_run(step).expect_err("refused").to_string()
    }

    pub(crate) fn write(&mut self, text: &str) -> F7Report {
        self.run(note(self.name, text)).unwrap().report
    }

    pub(crate) fn sync(&mut self, link: &str) -> F7Report {
        let before = self.secrets.clone();
        let r = self.run(F7Step::Sync { relay: link.into() }).unwrap().report;
        assert!(self.secrets == before, "a sync makes no keys, so nothing goes out before its keys are saved");
        println!("F-7: {}: {} · {} messages · state {} · {} key events · {} commits · {} key pairs", self.name, r.done, r.messages.len(), r.state, r.key_events, r.commits, r.secret_pairs);
        r
    }

    /// The row of public key events, as stored.
    pub(crate) fn key_row(&self) -> Vec<u8> {
        self.store().read_tagged(storage::ROW_SYNC_KEYS).unwrap().unwrap().1
    }

    pub(crate) fn store(&self) -> SqliteStore {
        SqliteStore::open(&self.db).unwrap()
    }

    pub(crate) fn id(&self) -> Identifier {
        hive::id_of(&groups::signer_from_seed(&self.seed).unwrap())
    }

    pub(crate) fn relaunch(&mut self) -> F7Report {
        self.core = Core::new(self.db.clone()).unwrap();
        let p = self.core.f7_restore(self.seed.clone(), self.secrets.clone()).unwrap();
        let r = self.save(p).report;
        assert_eq!((r.pending, r.sealed, r.refused), (0, 0, 0), "{}: everything reloads and opens", self.name);
        r
    }
}

pub(crate) fn note(name: &str, text: &str) -> F7Step {
    F7Step::Write { name: name.into(), text: text.into(), now: NOW.into() }
}

pub(crate) fn texts(r: &F7Report) -> Vec<&str> {
    r.messages.iter().map(|m| m.text.as_str()).collect()
}

/// A thread started without a relay to talk to: some other key stands in.
pub(crate) fn start_offline(phone: &mut Phone) {
    let p = rt().block_on(async {
        let relay = SyncNode::new(&[7; 32]).await.unwrap();
        let card = relay.card().await.unwrap();
        phone.core.f7.lock().unwrap().as_mut().unwrap().start_with(&card).await.unwrap()
    });
    phone.save(p);
}

/// Called from `cold_keys_are_exported_and_never_persisted`.
pub(crate) fn no_secret_reaches_the_store(db: &str) {
    let mut a = Phone::new(db.into(), "a");
    let dir = tempfile::tempdir().unwrap();
    let mut b = Phone::new(dir.path().join("b").to_string_lossy().into_owned(), "b");
    a.run(F7Step::Card).unwrap();
    start_offline(&mut a);
    let code = b.run(F7Step::Card).unwrap().code.unwrap();
    a.run(F7Step::Add { code }).unwrap();
    a.write("before");
    a.relaunch();
    a.write("after");
    let mut file = std::fs::read(db).unwrap();
    file.extend(std::fs::read(format!("{db}-wal")).unwrap_or_default());
    assert!(!contains(&file, &a.seed), "the F-7 device seed is not on disk");
    assert!(a.exports.len() >= 6);
    for export in &a.exports {
        let pairs = hive::secret_pairs(export).unwrap();
        assert!(!pairs.is_empty() && pairs.values().all(|sk| !contains(&file, sk)), "no F-7 secret from any step is on disk");
    }
    let s = SqliteStore::open(db).unwrap();
    for (row, tag) in [
        (storage::ROW_SYNC_KEYS, storage::FORMAT_KEYHIVE_DOC_EVENTS_V1),
        (storage::ROW_SYNC_COMMITS, storage::FORMAT_SUBDUCTION_COMMITS_V1),
        (storage::ROW_SYNC_MESSAGES, storage::FORMAT_AUTOMERGE_SAVE_V1),
        (storage::ROW_SYNC_THREAD, storage::FORMAT_SYNC_THREAD_V1),
    ] {
        let (got, bytes) = s.read_tagged(row).unwrap().unwrap();
        assert_eq!(got, tag, "{row}");
        assert!(contains(&file, &bytes[..bytes.len().min(48)]), "the search does find {row}");
    }
}

/// One device starts a thread, the other joins it, and nothing else.
#[test]
fn f7_one_device_starts_the_thread() {
    let dir = tempfile::tempdir().unwrap();
    let db = |n: &str| dir.path().join(n).to_string_lossy().into_owned();
    let (mut a, mut b) = (Phone::new(db("a"), "a"), Phone::new(db("b"), "b"));
    let nowhere = || "ws://127.0.0.1:9/#".to_string() + &"11".repeat(32);

    assert!(a.why(F7Step::Setup { replace: false }).contains("already set up"));
    assert!(a.why(note("a", "x")).contains("no thread yet"));
    start_offline(&mut a);
    assert!(a.why(F7Step::Start { relay: nowhere() }).contains("already started"));

    let card = b.run(F7Step::Card).unwrap().code.unwrap();
    assert!(b.why(F7Step::Add { code: card.clone() }).contains("only the device that started"));
    assert!(b.why(F7Step::Join { code: card.clone() }).contains("isn't a thread's code"));
    let own = a.run(F7Step::Card).unwrap().code.unwrap();
    assert!(a.why(F7Step::Add { code: own }).contains("own code"));
    // A code that was wrapped on its way still works.
    let wrapped = card.as_bytes().chunks(40).map(|c| std::str::from_utf8(c).unwrap()).collect::<Vec<_>>().join("\n ");
    let invite = a.run(F7Step::Add { code: wrapped }).unwrap().code.unwrap();

    b.run(F7Step::Join { code: invite.clone() }).unwrap();
    assert!(b.why(F7Step::Start { relay: nowhere() }).contains("already joined"));
    assert!(b.why(note("b", "too early")).contains("hasn't arrived"));
    // The same after a relaunch, and the starter stays put too.
    b.relaunch();
    assert!(b.why(note("b", "too early")).contains("hasn't arrived"));
    assert!(b.why(F7Step::Start { relay: nowhere() }).contains("already joined"));
    a.relaunch();
    assert!(a.why(F7Step::Join { code: invite }).contains("already started"));
    assert!(a.why(F7Step::Sync { relay: nowhere() }).contains("couldn't reach the relay"));
    assert!(a.why(F7Step::Sync { relay: "ws://127.0.0.1:9".into() }).contains("no #key"));
    assert_eq!(texts(&a.run(note("a", "still works")).unwrap().report), ["still works"]);

    // A step whose secrets weren't saved blocks the next one.
    a.core.f7_run(note("a", "never saved")).unwrap();
    assert!(a.why(note("a", "x")).contains("never saved"));
    assert_eq!(texts(&a.relaunch()), ["still works"], "and is gone after a relaunch");
}

/// The device run, on one machine: codes carried by hand, closing and opening
/// both apps at the awkward moments, the relay down and up again.
#[test]
#[ignore = "needs F6_RELAY"]
fn f7_two_phones() {
    let dir = tempfile::tempdir().unwrap();
    let db = |n: &str| dir.path().join(n).to_string_lossy().into_owned();
    let relay = Relay::start(dir.path());
    let link = format!("{}/#{}", relay.url, hex(relay.peer.as_bytes()));
    let (mut a, mut b) = (Phone::new(db("a"), "iphone"), Phone::new(db("b"), "android"));

    a.run(F7Step::Start { relay: link.clone() }).unwrap();
    a.relaunch();
    a.write("one, before android was added");
    a.sync(&link);

    // Android shows its code, then is closed: the key in the code must still
    // work when the iPhone uses it later.
    let card = b.run(F7Step::Card).unwrap().code.unwrap();
    println!("F-7: a device's code is {} characters", card.len());
    b.relaunch();
    let invite = a.run(F7Step::Add { code: card }).unwrap().code.unwrap();
    b.run(F7Step::Join { code: invite }).unwrap();
    let early = b.sync(&link);
    assert!(early.done.contains("didn't share"), "the relay hasn't heard of android yet: {}", early.done);
    a.relaunch();
    a.sync(&link);
    b.relaunch();
    let r = b.sync(&link);
    assert_eq!(texts(&r), ["one, before android was added"]);

    // Closed and opened again, then writing: Keyhive has to have reopened
    // what came before.
    b.relaunch();
    b.write("two, from android");
    b.sync(&link);
    a.relaunch();
    let r = a.sync(&link);
    assert_eq!(texts(&r), ["one, before android was added", "two, from android"]);

    // Offline: the relay is gone, both write, both are closed.
    let port = relay.port();
    drop(relay);
    a.write("three, iphone offline");
    b.write("three, android offline");
    b.write("four, android offline");
    assert!(a.why(F7Step::Sync { relay: link.clone() }).contains("couldn't reach the relay"));
    a.relaunch();
    b.relaunch();
    let relay = Relay::start_on(dir.path(), port);
    assert_eq!(link, format!("{}/#{}", relay.url, hex(relay.peer.as_bytes())), "same relay, same link");
    a.sync(&link);
    // Android's sync lands but the app dies before anything is saved.
    b.core.f7_run(F7Step::Sync { relay: link.clone() }).unwrap();
    assert_eq!(b.relaunch().messages.len(), 4, "what was saved before that sync");
    let rb = b.sync(&link);
    let ra = a.sync(&link);
    assert_eq!(ra.messages.len(), 5);
    assert_eq!((texts(&ra), &ra.state), (texts(&rb), &rb.state), "same messages, same order, same state");
    assert_eq!((ra.sealed, ra.refused, rb.sealed, rb.refused), (0, 0, 0, 0));

    let (ra, rb) = (a.relaunch(), b.relaunch());
    assert_eq!((texts(&ra), &ra.state), (texts(&rb), &rb.state), "and after a last relaunch");

    // The relay's files: no message text.
    let stored = files(&dir.path().join("relay"));
    assert!(!stored.is_empty());
    for (path, bytes) in &stored {
        assert!(ra.messages.iter().all(|m| !contains(bytes, m.text.as_bytes())), "plaintext in {}", path.display());
    }
    for p in [&a, &b] {
        search(p, Path::new(&p.db));
    }
}

fn search(p: &Phone, db: &Path) {
    let file = std::fs::read(db).unwrap();
    assert!(!contains(&file, &p.seed));
    for export in &p.exports {
        assert!(hive::secret_pairs(export).unwrap().values().all(|sk| !contains(&file, sk)));
    }
}
