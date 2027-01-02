//! Step 6 (frontier): threads synced under the identity itself. Every identity
//! is made here at run time. The tests marked with `F6_RELAY` go through the
//! same relay binary as F-6's.

use crate::docs::{Message, ThreadsDoc};
use crate::f6_sync::{found, SavedCommit, SyncNode};
use crate::f6_tests::{contains, hex, Relay};
use crate::hive::{self, Event, Events};
use crate::identity_sync::{SyncPending, SyncReport, SyncStanding, SyncStep, SyncThread};
use crate::runtime::rt;
use crate::storage::{self, DocStore as _, SqliteStore};
use crate::{ceremony, policy::GrantLevel, Core, CoreError, IdentityConfig, RootingLevel};
use automerge::{transaction::Transactable as _, ChangeHash};
use keyhive_core::event::static_event::StaticEvent;
use keyline::power::Power;
use std::collections::{BTreeSet, HashMap};
use std::path::Path;

const NOW: &str = "2027-01-01T00:00:00Z";
const EVERYTHING: &str = "threads";

/// A phone: its database, and the Keychain or Keystore beside it.
struct Phone {
    name: &'static str,
    db: String,
    core: Core,
    seed: Vec<u8>,
    secrets: Vec<u8>,
    exports: Vec<Vec<u8>>,
}

impl Phone {
    fn empty(dir: &Path, name: &'static str) -> Self {
        let db = dir.join(name).to_string_lossy().into_owned();
        Self { name, core: Core::new(db.clone()).unwrap(), db, seed: vec![], secrets: vec![], exports: vec![] }
    }

    /// A person's first phone, after the ceremony, with sync opened once.
    /// Returns their two backup keys too.
    fn first(dir: &Path, name: &'static str) -> (Self, [Vec<u8>; 2]) {
        let mut p = Self::empty(dir, name);
        let made = p.core.run_identity_ceremony(IdentityConfig { rooting_level: RootingLevel::Admin }).unwrap();
        p.seed = made.device_key.device_secret;
        let out = p.core.sync_open(p.seed.clone(), None).unwrap();
        assert!(p.save(out).report.done.contains("made its keys"));
        (p, [made.cold_keys.primary_admin_secret, made.cold_keys.recovery_secret])
    }

    /// What a shell does with a step's result: secrets first, then rows.
    fn save(&mut self, p: SyncPending) -> SyncPending {
        if let Some(seed) = &p.device_seed {
            self.seed = seed.clone();
        }
        self.secrets = p.prekey_secrets.clone();
        self.exports.push(p.prekey_secrets.clone());
        self.core.sync_commit().unwrap();
        p
    }

    fn run(&mut self, step: SyncStep) -> SyncPending {
        let p = self.core.sync_run(step).unwrap_or_else(|e| panic!("{}: {e}", self.name));
        self.save(p)
    }

    fn why(&self, step: SyncStep) -> String {
        self.core.sync_run(step).err().expect("refused").to_string()
    }

    /// Link `new` to this person with a backup key.
    fn link(&mut self, mut new: Phone, backup: &[u8]) -> Phone {
        let code = self.run(SyncStep::LinkCode).code.unwrap();
        let p = new.core.sync_link(code, backup.to_vec()).unwrap();
        new.save(p);
        new
    }

    fn write(&mut self, thread: &str, text: &str) {
        self.run(SyncStep::Write { thread: thread.into(), sender: self.name.into(), text: text.into(), now: NOW.into() });
    }

    /// One press of Sync, as often as it asks to go on.
    fn sync(&mut self, link: &str) -> SyncReport {
        for _ in 0..3 {
            let before = self.secrets.clone();
            let r = self.run(SyncStep::Sync { relay: link.into() }).report;
            println!("step 6: {}: {}", self.name, r.done);
            assert!(r.sync_again || self.secrets == before, "secrets made in a sync wait for the next one");
            if !r.sync_again {
                return r;
            }
        }
        panic!("{}: never done syncing", self.name);
    }

    fn relaunch(&mut self) -> SyncReport {
        self.core = Core::new(self.db.clone()).unwrap();
        self.core.reload_identity(self.seed.clone()).unwrap();
        let p = self.core.sync_open(self.seed.clone(), Some(self.secrets.clone())).unwrap();
        assert!(p.prekey_secrets == self.secrets, "a launch makes no keys");
        let r = self.save(p).report;
        assert_eq!(r.pending, 0);
        r
    }

    /// Start a thread without a relay to talk to: some other key stands in.
    fn start_offline(&mut self, name: &str, from: Option<&str>) -> SyncReport {
        let card = rt().block_on(async { SyncNode::new(&[7; 32]).await.unwrap().card().await.unwrap() });
        let p = {
            let mut slot = self.core.sync.lock().unwrap();
            slot.as_mut().unwrap().start_with(&self.store(), name, from, &card).unwrap()
        };
        self.save(p).report
    }

    fn store(&self) -> SqliteStore {
        SqliteStore::open(&self.db).unwrap()
    }

    fn file(&self) -> Vec<u8> {
        let mut f = std::fs::read(&self.db).unwrap();
        f.extend(std::fs::read(format!("{}-wal", self.db)).unwrap_or_default());
        f
    }

    /// All this phone has that another could be handed.
    fn everything(&self) -> (Events, Vec<SavedCommit>) {
        let slot = self.core.sync.lock().unwrap();
        let (node, _, docs) = slot.as_ref().unwrap().inside();
        rt().block_on(async {
            let mut commits = vec![];
            for d in docs {
                commits.extend(node.commits(d).await.unwrap());
            }
            (node.all_events().await, commits)
        })
    }

    /// What this phone's keys open of `commits`, given `events`.
    fn opens(&self, events: Events, commits: &[SavedCommit]) -> BTreeSet<ChangeHash> {
        let seed: [u8; 32] = self.seed.clone().try_into().unwrap();
        rt().block_on(async {
            let (node, _) = SyncNode::restore(&seed, Some(&self.secrets), events, vec![]).await.unwrap();
            node.opens(commits).await
        })
    }
}

fn thread<'a>(r: &'a SyncReport, name: &str) -> &'a SyncThread {
    r.threads.iter().find(|t| t.name == name).expect("a thread by that name")
}

fn texts<'a>(r: &'a SyncReport, name: &str) -> Vec<&'a str> {
    thread(r, name).messages.iter().map(|m| m.text.as_str()).collect()
}

fn clean(r: &SyncReport) {
    for t in &r.threads {
        assert_eq!((t.sealed, t.refused, t.standing.clone()), (0, 0, SyncStanding::Member), "{}: {}", t.name, r.done);
    }
}

fn message(text: &str) -> Message {
    Message { message_id: text.into(), sender_id: "me".into(), sent_at: NOW.into(), content: text.into(), ..Default::default() }
}

/// The app's own threads document, as a screen saves it.
fn save_threads(p: &Phone, threads: &[(&str, &[&str])]) -> ThreadsDoc {
    let doc = ThreadsDoc { threads: threads.iter().map(|(n, m)| (n.to_string(), m.iter().map(|t| message(t)).collect())).collect::<HashMap<_, _>>() };
    let h = p.core.open_typed_doc(EVERYTHING.into(), crate::DocKind::Threads).unwrap();
    p.core.put_threads(h, doc.clone()).unwrap();
    p.core.save(h).unwrap();
    doc
}

/// Part 1. A phone set up by the ceremony, recovered, or linked opens every
/// thread another phone of the same person starts, also after a restart. The
/// control is the same phone with only the key its identity row names.
fn opens_every_new_thread(how: &str) {
    const TRIES: usize = 40;
    let dir = tempfile::tempdir().unwrap();
    let (mut a, backup) = Phone::first(dir.path(), "a");
    // `reader` is the phone under test; `writer` another of the same person.
    let (writer, mut reader) = match how {
        "ceremony" => {
            let b = a.link(Phone::empty(dir.path(), "b"), &backup[0]);
            (b, a)
        }
        "recover" => {
            let report = a.core.recover_identity(backup[1].clone()).unwrap();
            let old = (a.seed.clone(), a.secrets.clone());
            let new = report.device_key.device_secret;
            let copy = dir.path().join("recovered");
            std::fs::copy(&a.db, &copy).unwrap();
            let mut b = Phone { seed: new.clone(), ..Phone::empty(dir.path(), "recovered") };
            let p = b.core.sync_open(new, None).unwrap();
            b.save(p);
            (a.seed, a.secrets) = old;
            let p = a.core.sync_open(a.seed.clone(), Some(a.secrets.clone())).unwrap();
            a.save(p);
            (a, b)
        }
        _ => {
            let b = a.link(Phone::empty(dir.path(), "b"), &backup[0]);
            (a, b)
        }
    };
    // The two know each other's keys, as they do after a sync.
    let (known, _) = reader.everything();
    rt().block_on(async { writer.core.sync.lock().unwrap().as_ref().unwrap().inside().0.take(known.clone()).await.unwrap() });
    let (mut events, mut commits) = (Events::new(), vec![]);
    rt().block_on(async {
        let slot = writer.core.sync.lock().unwrap();
        let (node, identity, _) = slot.as_ref().unwrap().inside();
        let about = node.events().await.unwrap();
        for i in 0..TRIES {
            let mut am = automerge::AutoCommit::new();
            am.put(automerge::ROOT, "n", i as u64).unwrap();
            let (doc, made) = found(&about, identity, &mut am).await.unwrap();
            node.take(made).await.unwrap();
            node.push(doc, &mut am).await.unwrap();
            commits.extend(node.commits(doc).await.unwrap());
        }
        events.extend(node.all_events().await);
    });
    assert_eq!(commits.len(), TRIES);
    let given: Events = known.into_iter().chain(events).collect();
    assert_eq!(reader.opens(given.clone(), &commits).len(), TRIES, "{how}");
    reader.relaunch();
    assert_eq!(reader.opens(given, &commits).len(), TRIES, "{how}, after a restart");
    println!("step 6, part 1: {how}: {TRIES} of {TRIES} new threads open, before and after a restart");
}

#[test]
fn s6_every_new_thread_opens_after_the_ceremony() {
    opens_every_new_thread("ceremony");
}

#[test]
fn s6_every_new_thread_opens_after_recover() {
    opens_every_new_thread("recover");
}

#[test]
fn s6_every_new_thread_opens_on_a_linked_phone() {
    opens_every_new_thread("link");
}

/// Part 1's control: what the rows the ceremony writes give another phone.
#[test]
fn s6_the_key_in_the_identity_row_opens_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut p = Phone::empty(dir.path(), "a");
    let made = p.core.run_identity_ceremony(IdentityConfig { rooting_level: RootingLevel::Admin }).unwrap();
    let rows = |p: &Phone| -> Events {
        [ceremony::IDENTITY_KEYOPS_ROW_ID, ceremony::IDENTITY_ROW_ID]
            .iter()
            .flat_map(|r| hive::decode_events(&p.store().read_tagged(r).unwrap().unwrap().1).unwrap())
            .collect()
    };
    let opened = |p: &Phone, rows: Events| {
        rt().block_on(async {
            let mut am = automerge::AutoCommit::new();
            am.put(automerge::ROOT, "x", 1).unwrap();
            let owner = hive::root_subject(&rows).unwrap();
            let (doc, made) = found(&rows, owner, &mut am).await.unwrap();
            let events: Events = rows.iter().cloned().chain(made).collect();
            // another member writes: here, any other phone's key in the identity
            let seed: [u8; 32] = p.seed.clone().try_into().unwrap();
            let secrets = (!p.secrets.is_empty()).then_some(p.secrets.as_slice());
            let (node, _) = SyncNode::restore(&seed, secrets, events, vec![]).await.unwrap();
            node.push(doc, &mut am).await.is_ok()
        })
    };
    p.seed = made.device_key.device_secret;
    assert!(!opened(&p, rows(&p)), "locked with a key whose secret is gone");
    let out = p.core.sync_open(p.seed.clone(), None).unwrap();
    p.save(out);
    assert!(opened(&p, rows(&p)), "the identity row follows once sync has opened");
}

/// Part 2. The new document has the same messages, nothing of any other thread,
/// and the stored original doesn't change.
#[test]
fn s6_one_thread_in_a_document_of_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let (mut a, _) = Phone::first(dir.path(), "a");
    let all = save_threads(&a, &[("ann", &["hello ann", "second"]), ("bob", &["a secret for bob"])]);
    let original = a.store().read_tagged(EVERYTHING).unwrap().unwrap();
    let r = a.start_offline("ann", Some(EVERYTHING));
    assert_eq!(texts(&r, "ann"), ["hello ann", "second"]);
    assert!(a.why(SyncStep::Start { name: "ann".into(), copy_from: None, relay: String::new() }).contains("already a synced thread"));
    assert!(a.why(SyncStep::Start { name: "nobody".into(), copy_from: Some(EVERYTHING.into()), relay: String::new() }).contains("no stored thread"));
    assert!(a.store().read_tagged(EVERYTHING).unwrap().unwrap() == original, "the original isn't touched");

    let ids = a.store().ids_with_prefix("sync:messages:").unwrap();
    assert_eq!(ids.len(), 1);
    let saved = a.store().read(&ids[0]).unwrap().unwrap();
    let mut doc = automerge::AutoCommit::load(&saved).unwrap();
    let held: ThreadsDoc = autosurgeon::hydrate(&doc).unwrap();
    assert_eq!(held.threads.into_values().collect::<Vec<_>>(), vec![all.threads["ann"].clone()], "every field, in order");
    // Uncompressed, every change since the beginning.
    let raw: Vec<u8> = doc.get_changes(&[]).iter().flat_map(|c| c.raw_bytes().to_vec()).collect();
    for other in [&b"secret for bob"[..], b"bob", b"ann\0"] {
        assert!(!contains(&raw, other), "no other thread, and not this one's private name");
    }
    let plain = |w: &[u8]| contains(&raw, w);
    assert!(plain(b"hello ann"), "the search would have found them");
    assert_eq!(texts(&a.relaunch(), "ann"), ["hello ann", "second"]);
}

/// Called from `cold_keys_are_exported_and_never_persisted`.
pub(crate) fn no_secret_reaches_the_store(dir: &Path) {
    let (mut a, backup) = Phone::first(dir, "s6-a");
    save_threads(&a, &[("ann", &["hello"])]);
    a.start_offline("ann", Some(EVERYTHING));
    a.write("ann", "before");
    let mut b = a.link(Phone::empty(dir, "s6-b"), &backup[1]);
    b.relaunch();
    let (known, _) = b.everything();
    rt().block_on(async { a.core.sync.lock().unwrap().as_ref().unwrap().inside().0.take(known).await.unwrap() });
    a.relaunch();
    let b_id = b.relaunch().phone;
    a.core.sync_remove_phone(b_id, backup[0].clone()).err().expect("the last take was never saved");
    for p in [&a, &b] {
        let file = p.file();
        for seed in [&a.seed, &b.seed, &backup[0], &backup[1]] {
            assert!(!contains(&file, seed), "{}: no device or backup key is on disk", p.name);
        }
        for export in a.exports.iter().chain(&b.exports) {
            let pairs = hive::secret_pairs(export).unwrap();
            assert!(!pairs.is_empty() && pairs.values().all(|sk| !contains(&file, sk)), "{}: no exported secret is on disk", p.name);
        }
    }
    let s = a.store();
    for id in s.ids_with_prefix("sync:").unwrap() {
        let tag = s.read_tagged(&id).unwrap().unwrap().0;
        let want = match id.as_str() {
            storage::ROW_IDENTITY_SYNC_KEYS => storage::FORMAT_KEYHIVE_DOC_EVENTS_V1,
            storage::ROW_IDENTITY_SYNC_THREADS => storage::FORMAT_SYNC_THREADS_V1,
            id if id.starts_with("sync:commits:") => storage::FORMAT_SUBDUCTION_COMMITS_V1,
            _ => storage::FORMAT_AUTOMERGE_SAVE_V1,
        };
        assert_eq!(tag, want, "{id}");
    }
}

/// Wrong codes, wrong keys, wrong order.
#[test]
fn s6_refusals() {
    let dir = tempfile::tempdir().unwrap();
    let (mut a, backup) = Phone::first(dir.path(), "a");
    let (mut f, f_backup) = Phone::first(dir.path(), "f");
    a.start_offline("t", None);
    let mine = a.run(SyncStep::MyCode).code.unwrap();
    let theirs = f.run(SyncStep::MyCode).code.unwrap();
    let invite = |code: &str| SyncStep::Invite { thread: "t".into(), code: code.into(), name: "friend".into() };
    assert!(a.why(invite(&mine)).contains("your own code"));
    assert!(a.why(invite("lfs-person:00")).contains("decode"));
    assert!(a.why(invite("hello")).contains("isn't a person's code"));
    a.run(invite(&theirs));
    assert!(a.why(invite(&theirs)).contains("already in the thread"));
    assert!(a.why(SyncStep::Write { thread: "x".into(), sender: "a".into(), text: "x".into(), now: NOW.into() }).contains("no synced thread"));

    let link = a.run(SyncStep::LinkCode).code.unwrap();
    let b = Phone::empty(dir.path(), "b");
    let refuse = |r: Result<SyncPending, CoreError>| r.err().expect("refused").to_string();
    assert!(refuse(b.core.sync_link(link.clone(), f_backup[0].clone())).contains("isn't a backup key"), "another person's backup key");
    assert!(refuse(b.core.sync_link(link.clone(), a.seed.clone())).contains("isn't a backup key"), "a phone's key isn't one either");
    assert!(!b.core.identity_enrolled(), "nothing was stored");
    assert!(matches!(f.core.sync_link(link, backup[0].clone()), Err(CoreError::IdentityAlreadyEnrolled)));
    let me = a.run(SyncStep::MyCode).report.phone;
    assert!(refuse(a.core.sync_remove_phone(me, backup[0].clone())).contains("from another of your phones"));
    assert!(refuse(a.core.sync_remove_phone("nope".into(), backup[0].clone())).contains("no such phone"));
    // Nothing above left a trace that stops the next step.
    a.write("t", "still fine");
    assert!(refuse(b.core.sync_open(b"x".repeat(32), None)).contains("row"), "no identity stored");
    assert!(refuse(a.core.sync_open(vec![9; 32], None)).contains("isn't part of the identity"));
}

/// Every mix of events an attacker could load, as in F-8.
fn attacker_opens(thief: &Phone, own: &Events, own_commits: &[SavedCommit], others: &[&Phone]) -> BTreeSet<ChangeHash> {
    let (mut given, mut commits) = (Events::new(), own_commits.to_vec());
    for p in others {
        let (e, c) = p.everything();
        given.extend(e);
        commits.extend(c);
    }
    let without = |drop: fn(&Event) -> bool| given.iter().filter(|e| !drop(e)).cloned().collect::<Events>();
    let removal = |e: &Event| matches!(e, StaticEvent::Revoked(_));
    assert!(given.iter().any(removal), "the events handed over do include the removal");
    let mut all = BTreeSet::new();
    for extra in [given.clone(), without(|e| matches!(e, StaticEvent::Revoked(_))), without(|e| !matches!(e, StaticEvent::CgkaOperation(_))), vec![]] {
        all.extend(thief.opens(own.iter().cloned().chain(extra).collect(), &commits));
    }
    all
}

fn held(p: &Phone) -> BTreeSet<ChangeHash> {
    let (events, commits) = p.everything();
    p.opens(events, &commits)
}

/// Part 3, all of it, through the relay: two phones of one person and a friend
/// share a thread copied from the app's own; one phone is removed from the
/// identity; a third is linked after that.
#[test]
#[ignore = "needs F6_RELAY"]
fn s6_link_invite_remove() {
    let dir = tempfile::tempdir().unwrap();
    let relay = Relay::start(dir.path());
    let link = format!("{}/#{}", relay.url, hex(relay.peer.as_bytes()));
    let (mut a, backup) = Phone::first(dir.path(), "phone 1");
    let (mut f, _) = Phone::first(dir.path(), "friend");
    a.core.grant_member("demo".into(), GrantLevel::Read).unwrap();
    save_threads(&a, &[("ann", &["old one", "old two"]), ("bob", &["for bob only"])]);

    // Start, from the stored thread, and a second thread to see both follow.
    for (name, from) in [("ann", Some(EVERYTHING.to_string())), ("plans", None)] {
        a.run(SyncStep::Start { name: name.into(), copy_from: from, relay: link.clone() });
    }
    clean(&a.sync(&link));

    // Link a second phone: a code and a backup key, then each syncs.
    let mut b = a.link(Phone::empty(dir.path(), "phone 2"), &backup[0]);
    b.core.reload_identity(b.seed.clone()).unwrap();
    b.sync(&link);
    assert_eq!(a.sync(&link).phones.len(), 2, "the first phone learns of it");
    let r = b.sync(&link);
    clean(&r);
    assert_eq!(texts(&r, "ann"), ["old one", "old two"]);
    b.write("ann", "from phone 2");
    b.write("plans", "both threads");
    b.sync(&link);

    // Invite a friend from the second phone.
    let code = f.run(SyncStep::MyCode).code.unwrap();
    println!("step 6: a person's code is {} characters", code.len());
    let invite = b.run(SyncStep::Invite { thread: "ann".into(), code, name: "Ann".into() }).code.unwrap();
    f.run(SyncStep::Join { code: invite, name: "from a friend".into() });
    b.sync(&link);
    let r = f.sync(&link);
    clean(&r);
    assert_eq!(texts(&r, "from a friend"), ["old one", "old two", "from phone 2"]);
    f.write("from a friend", "from ann");
    f.sync(&link);

    let r = a.sync(&link);
    clean(&r);
    assert_eq!(texts(&r, "ann"), ["old one", "old two", "from phone 2", "from ann"]);
    // People, not keys: two in the thread, and my own two phones.
    let people = &thread(&r, "ann").people;
    assert_eq!(people.len(), 2, "{people:?}");
    let ann = people.iter().find(|p| !p.is_me).unwrap();
    assert!(!ann.removable, "phone 2 invited them, so phone 1 needs a backup key");
    assert_eq!(r.phones.iter().filter(|p| p.is_this).count(), 1);
    assert!(a.why(SyncStep::RemovePerson { thread: "ann".into(), person: ann.id.clone() }).contains("takes a backup key"));
    let r = b.sync(&link);
    let there = thread(&r, "ann").people.iter().find(|p| !p.is_me).unwrap();
    assert!(there.removable && there.name == "Ann", "phone 2 may, and knows their name");

    // Phones act at Edit, through the identity, and are named in no thread.
    for p in [&a, &b] {
        let slot = p.core.sync.lock().unwrap();
        let (node, identity, docs) = slot.as_ref().unwrap().inside();
        rt().block_on(async {
            for d in docs {
                assert_eq!(node.levels(d.into()).await.unwrap().get(&node.id()), Some(&Power::Edit));
                assert!(!node.named(d.into()).await.unwrap().contains_key(&node.id()));
            }
            assert_eq!(node.levels(identity).await.unwrap().get(&node.id()), Some(&Power::Edit));
        });
    }

    // What the relay and a friend hold says nothing of the unrelated group.
    let demo = hive::root_subject(&hive::decode_events(&a.store().read_tagged("group:demo").unwrap().unwrap().1).unwrap()).unwrap();
    for p in [&b, &f] {
        assert!(!contains(&p.file(), &demo.to_bytes()), "{} never hears of the group", p.name);
    }

    // Phone 2 has the last word, then is removed on phone 1.
    b.write("ann", "phone 2's last word");
    b.sync(&link);
    a.sync(&link);
    f.sync(&link);
    let before = held(&b);
    let (b_knew, b_commits) = b.everything();
    let b_id = b.run(SyncStep::MyCode).report.phone;
    let p = a.core.sync_remove_phone(b_id.clone(), backup[1].clone()).unwrap();
    let r = a.save(p).report;
    assert_eq!(r.invite_again, ["".to_string() + &ann.id + " in ann"], "the friend phone 2 had invited");
    assert_eq!(r.phones.len(), 1);
    assert!(a.core.sync_remove_phone(b_id, backup[1].clone()).is_err(), "gone already");
    // Invite the friend again, and go on.
    let code = f.run(SyncStep::MyCode).code.unwrap();
    a.run(SyncStep::Invite { thread: "ann".into(), code, name: "Ann".into() });
    a.write("ann", "after the removal");
    a.write("plans", "here too");
    clean(&a.sync(&link));
    let r = f.sync(&link);
    clean(&r);
    f.write("from a friend", "ann is still here");
    f.sync(&link);
    let r = a.sync(&link);
    clean(&r);
    let all = ["old one", "old two", "from phone 2", "from ann", "phone 2's last word", "after the removal", "ann is still here"];
    assert_eq!(texts(&r, "ann"), all);

    // The removed phone, honestly: told so, and nothing new.
    for _ in 0..2 {
        let r = b.sync(&link);
        assert!(r.done.contains("no longer in ann") && r.done.contains("no longer in plans"), "{}", r.done);
        assert_eq!(texts(&r, "ann"), all[..5]);
        assert!(r.threads.iter().all(|t| t.standing == SyncStanding::Removed));
        assert!(b.why(SyncStep::Write { thread: "ann".into(), sender: "b".into(), text: "?".into(), now: NOW.into() }).contains("no longer"));
        b.relaunch();
    }
    // And as an attacker with everything the others hold.
    assert_eq!(attacker_opens(&b, &b_knew, &b_commits, &[&a, &f]), before, "old changes open, new ones don't");
    assert!(held(&a).difference(&before).count() >= 5, "the others did write more");

    // A third phone, linked after the removal, reads it all, the removed
    // phone's last words included.
    let mut c = a.link(Phone::empty(dir.path(), "phone 3"), &backup[0]);
    c.sync(&link);
    a.sync(&link);
    let r = c.sync(&link);
    clean(&r);
    assert_eq!(texts(&r, "ann"), all);
    assert_eq!(texts(&r, "plans"), ["both threads", "here too"]);
    c.write("ann", "from phone 3");
    c.sync(&link);
    for p in [&mut a, &mut f] {
        let r = p.sync(&link);
        clean(&r);
        assert_eq!(thread(&r, if p.name == "friend" { "from a friend" } else { "ann" }).messages.last().unwrap().text, "from phone 3");
        clean(&p.relaunch());
    }

    // The identity's own rows kept up: a launch and Recover start from who is
    // in it now, without the removed phone.
    a.relaunch();
    let report = a.core.recover_identity(backup[0].clone()).unwrap();
    assert_eq!(report.identity_members, 5, "two backup keys, phones 1 and 3, and the new one");
    assert_eq!((report.groups_migrated, report.groups_unrecovered.len()), (1, 0));
}

/// Removing a person: by the phone that invited them, and with a backup key.
#[test]
#[ignore = "needs F6_RELAY"]
fn s6_remove_a_person() {
    let dir = tempfile::tempdir().unwrap();
    let relay = Relay::start(dir.path());
    let link = format!("{}/#{}", relay.url, hex(relay.peer.as_bytes()));
    let (mut a, backup) = Phone::first(dir.path(), "phone 1");
    a.run(SyncStep::Start { name: "t".into(), copy_from: None, relay: link.clone() });
    a.write("t", "one");
    let mut friends = [Phone::first(dir.path(), "friend 1").0, Phone::first(dir.path(), "friend 2").0];
    for f in &mut friends {
        let code = f.run(SyncStep::MyCode).code.unwrap();
        let invite = a.run(SyncStep::Invite { thread: "t".into(), code, name: f.name.into() }).code.unwrap();
        f.run(SyncStep::Join { code: invite, name: "t".into() });
        a.sync(&link);
        clean(&f.sync(&link));
    }
    let [f1, f2] = &mut friends;
    let (id1, id2) = (f1.run(SyncStep::MyCode).report.identity, f2.run(SyncStep::MyCode).report.identity);
    a.run(SyncStep::RemovePerson { thread: "t".into(), person: id1 });
    a.write("t", "two");
    a.sync(&link);
    clean(&f2.sync(&link));
    let r = f1.sync(&link);
    assert!(r.done.contains("no longer in t"), "{}", r.done);
    assert_eq!(texts(&r, "t"), ["one"]);
    let p = a.core.sync_remove_person("t".into(), id2, backup[0].clone()).unwrap();
    assert!(a.save(p).report.invite_again.is_empty());
    a.write("t", "three");
    a.sync(&link);
    let r = f2.sync(&link);
    assert!(r.done.contains("no longer in t"), "{}", r.done);
    assert_eq!(texts(&r, "t"), ["one", "two"]);
    assert_eq!(thread(&a.relaunch(), "t").people.len(), 1);
}
