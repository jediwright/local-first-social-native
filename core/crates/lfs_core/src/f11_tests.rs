//! F-11 (frontier): the keys a device saves don't grow because the app was
//! closed and opened. Devices are driven as in F-7. Never compare secrets with
//! `assert_eq!`: a failure would print them.
//!
//! The two tests with a relay need the same relay binary as F-6 (`F6_RELAY`).

use crate::f1_device::not_own_key_op;
use crate::f6_tests::{hex, Relay};
use crate::f7_device::F7Step;
use crate::f7_tests::{start_offline, texts, Phone};
use crate::hive;
use crate::storage::{self, DocStore as _};

fn pairs(p: &Phone) -> usize {
    hive::secret_pairs(&p.secrets).unwrap().len()
}

/// Close and open `p` several times: nothing it saves may change.
fn steady(p: &mut Phone, when: &str) {
    let (secrets, rows) = (p.secrets.clone(), p.key_row());
    for _ in 0..2 {
        p.relaunch();
    }
    println!("F-11: {} {when}: {} key pairs before two launches, {} after", p.name, hive::secret_pairs(&secrets).unwrap().len(), pairs(p));
    assert!(p.secrets == secrets, "{} {when}: a launch changed the saved secrets", p.name);
    assert!(p.key_row() == rows, "{} {when}: a launch changed the saved key events", p.name);
}

/// Without a relay: set up, a code shown, a thread started and written to.
#[test]
fn f11_a_launch_makes_no_keys() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = Phone::new(dir.path().join("a").to_string_lossy().into_owned(), "a");
    steady(&mut a, "set up, no thread");
    a.run(F7Step::Card).unwrap();
    steady(&mut a, "after showing its code");
    start_offline(&mut a);
    a.write("one");
    steady(&mut a, "with a thread");
    a.write("two");
    steady(&mut a, "after writing again");
    assert_eq!(texts(&a.relaunch()), ["one", "two"]);
}

/// Make `p`'s rows what F-7 to F-10 saved: the secrets are kept, the device's
/// own key events are left out.
fn as_saved_before(p: &Phone) {
    let own = p.id();
    let all = hive::decode_events(&p.key_row()).unwrap();
    let old: hive::Events = all.iter().filter(|e| not_own_key_op(e, &own)).cloned().collect();
    assert!(old.len() < all.len(), "there was something to leave out");
    p.store().write_keyhive_doc_events(storage::ROW_SYNC_KEYS, &hive::encode_events(&old)).unwrap();
}

/// Rows from before open, make one last set of keys, and then stay as they are.
#[test]
fn f11_rows_from_before_settle_after_one_launch() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = Phone::new(dir.path().join("a").to_string_lossy().into_owned(), "a");
    start_offline(&mut a);
    a.write("written before the update");
    as_saved_before(&a);
    let before = pairs(&a);
    assert_eq!(texts(&a.relaunch()), ["written before the update"]);
    assert_eq!(pairs(&a), before + 9, "one last set");
    steady(&mut a, "after the update");
    a.write("written after it");
    assert_eq!(texts(&a.relaunch()), ["written before the update", "written after it"]);
}

/// The two test devices' own history: a thread synced over several launches of
/// the earlier build, then the update. The relay still has the key events the
/// devices didn't keep, and gives them back once.
#[test]
#[ignore = "needs F6_RELAY"]
fn f11_a_synced_thread_from_before() {
    let dir = tempfile::tempdir().unwrap();
    let phone = |n: &'static str| Phone::new(dir.path().join(n).to_string_lossy().into_owned(), n);
    let relay = Relay::start(dir.path());
    let link = format!("{}/#{}", relay.url, hex(relay.peer.as_bytes()));
    let (mut a, mut b) = (phone("a"), phone("b"));
    a.run(F7Step::Start { relay: link.clone() }).unwrap();
    let code = b.run(F7Step::Card).unwrap().code.unwrap();
    let invite = a.run(F7Step::Add { code }).unwrap().code.unwrap();
    b.run(F7Step::Join { code: invite }).unwrap();
    a.sync(&link);
    b.sync(&link);
    for text in ["one", "two"] {
        for p in [&mut a, &mut b] {
            let had = pairs(p);
            as_saved_before(p);
            p.relaunch();
            assert_eq!(pairs(p), had + 9, "the growth this entry is about");
            p.sync(&link);
            p.write(text);
            p.sync(&link);
        }
    }

    // The update.
    for p in [&mut a, &mut b] {
        let had = pairs(p);
        as_saved_before(p);
        p.relaunch();
        assert_eq!(pairs(p), had + 9, "one last set");
        steady(p, "after the update");
    }
    for _ in 0..2 {
        a.sync(&link);
        b.sync(&link);
    }
    for p in [&mut a, &mut b] {
        steady(p, "after the update, synced");
        let (secrets, rows) = (p.secrets.clone(), p.key_row());
        p.sync(&link);
        assert!(p.secrets == secrets && p.key_row() == rows, "a later sync adds nothing");
    }
    a.write("three");
    a.sync(&link);
    assert_eq!(texts(&b.sync(&link)), ["one", "one", "two", "two", "three"]);
    b.write("four");
    b.sync(&link);
    assert_eq!(a.sync(&link).messages.len(), 6);
    steady(&mut a, "at the end");
    steady(&mut b, "at the end");
}

/// Launches between every step of a thread's life, through a relay. A code
/// shown before several launches still works, everything written before and
/// after opens, and neither side's launches add to what the other holds.
#[test]
#[ignore = "needs F6_RELAY"]
fn f11_relaunches_with_a_relay() {
    let dir = tempfile::tempdir().unwrap();
    let phone = |n: &'static str| Phone::new(dir.path().join(n).to_string_lossy().into_owned(), n);
    let relay = Relay::start(dir.path());
    let link = format!("{}/#{}", relay.url, hex(relay.peer.as_bytes()));
    let (mut a, mut b) = (phone("a"), phone("b"));

    let code = b.run(F7Step::Card).unwrap().code.unwrap();
    steady(&mut b, "after showing its code");
    a.run(F7Step::Start { relay: link.clone() }).unwrap();
    a.write("one");
    steady(&mut a, "before its first sync");
    a.sync(&link);
    let invite = a.run(F7Step::Add { code }).unwrap().code.unwrap();
    steady(&mut a, "after adding b");
    a.sync(&link);
    b.run(F7Step::Join { code: invite }).unwrap();
    b.sync(&link);
    steady(&mut b, "joined");

    let mut said = vec!["one".to_string()];
    for round in 0..3 {
        for writer in [0, 1] {
            let text = format!("{writer}{round}");
            let (w, r) = if writer == 0 { (&mut a, &mut b) } else { (&mut b, &mut a) };
            w.write(&text);
            w.sync(&link);
            steady(w, "wrote and synced");
            said.push(text);
            assert_eq!(texts(&r.sync(&link)), said);
            steady(r, "read it");
        }
    }

    // Both are level. From here on, launching and syncing adds nothing anywhere.
    a.sync(&link);
    b.sync(&link);
    let level = (a.secrets.clone(), b.secrets.clone(), a.key_row(), b.key_row());
    for _ in 0..3 {
        a.relaunch();
        a.sync(&link);
        b.relaunch();
        b.sync(&link);
    }
    assert!(a.secrets == level.0 && b.secrets == level.1, "no new secrets");
    assert!(a.key_row() == level.2 && b.key_row() == level.3, "no new key events, on either device");

    // Removed, then added back with a code shown before more launches.
    let gone = a.relaunch().removable.remove(0);
    a.run(F7Step::Remove { device: gone }).unwrap();
    a.write("without b");
    a.sync(&link);
    assert!(b.sync(&link).done.contains("was removed"));
    steady(&mut b, "removed");
    let code = b.run(F7Step::Card).unwrap().code.unwrap();
    steady(&mut b, "removed, showing its code");
    a.run(F7Step::Add { code }).unwrap();
    a.sync(&link);
    said.push("without b".into());
    assert_eq!(texts(&b.sync(&link)), said);
    steady(&mut b, "added back");
    b.write("back");
    b.sync(&link);
    said.push("back".into());
    assert_eq!(texts(&a.sync(&link)), said);
    steady(&mut a, "at the end");
}
