//! F-8 (frontier): removing a device from an encrypted thread. Devices are
//! driven as in F-7; every one is a test identity made at run time.
//!
//! What a removed device can read is tested two ways. Honestly: it syncs, and
//! the relay gives it nothing. And as an attacker: `attacker_opens` hands its
//! saved keys every ciphertext and every key event the others hold, in several
//! mixes, skipping the relay and the app, and counts what opens.
//!
//! Needs the same relay binary as F-6 (`F6_RELAY`).

use crate::f6_sync::{SavedCommit, SyncNode};
use crate::f6_tests::{hex, Relay};
use crate::f7_device::{F7Report, F7Step};
use crate::f7_tests::{note, texts, Phone};
use crate::hive::{Event, Events};
use crate::runtime::rt;
use automerge::{AutoCommit, ChangeHash};
use keyhive_core::event::static_event::StaticEvent;
use keyhive_crypto::identifier::Identifier;
use keyline::power::Power;
use std::collections::BTreeSet;
use tempfile::TempDir;

type Hashes = BTreeSet<ChangeHash>;

struct Room {
    dir: TempDir,
    relay: Option<Relay>,
    link: String,
}

impl Room {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let relay = Relay::start(dir.path());
        let link = format!("{}/#{}", relay.url, hex(relay.peer.as_bytes()));
        Self { dir, relay: Some(relay), link }
    }

    fn phone(&self, name: &'static str) -> Phone {
        Phone::new(self.dir.path().join(name).to_string_lossy().into_owned(), name)
    }

    /// The same relay, stopped and started on its own files.
    fn restart_relay(&mut self) {
        let port = self.relay.as_ref().unwrap().port();
        self.relay = None;
        self.relay = Some(Relay::start_on(self.dir.path(), port));
    }

    /// `starter` starts a thread, says "one", and sends it.
    fn start(&self, starter: &mut Phone) {
        starter.run(F7Step::Start { relay: self.link.clone() }).unwrap();
        starter.write("one");
        starter.sync(&self.link);
    }

    /// Add `joiner`, and sync both. Returns what the starter's Remove button
    /// for it says, which is also what its own screen shows.
    fn join(&self, starter: &mut Phone, joiner: &mut Phone) -> String {
        let card = joiner.run(F7Step::Card).unwrap().code.unwrap();
        let added = starter.run(F7Step::Add { code: card }).unwrap();
        let joined = joiner.run(F7Step::Join { code: added.code.unwrap() }).unwrap().report;
        assert!(joined.removable.is_empty(), "a device that joined is offered no removal");
        starter.sync(&self.link);
        joiner.sync(&self.link);
        let shown = |name: &String| joined.device_prefix.contains(name.as_str());
        added.report.removable.into_iter().find(shown).expect("offered under the name its own screen shows")
    }
}

/// The Remove button's step, saved as the shells save it.
fn remove(starter: &mut Phone, device: &str) {
    let r = starter.run(F7Step::Remove { device: device.into() }).unwrap().report;
    println!("F-8: {}", r.done);
    assert!(!r.removable.iter().any(|d| d == device), "and its button is gone");
}

/// Every change in this phone's thread.
fn held(p: &Phone) -> Hashes {
    let mut side = p.core.f7.lock().unwrap();
    let (_, _, am) = side.as_mut().unwrap().inside();
    am.get_changes(&[]).iter().map(|c| c.hash()).collect()
}

fn id(p: &Phone) -> Identifier {
    p.core.f7.lock().unwrap().as_mut().unwrap().inside().0.id()
}

/// All this phone has that another could be handed: key events, ciphertext.
fn everything(p: &Phone) -> (Events, Vec<SavedCommit>) {
    let mut side = p.core.f7.lock().unwrap();
    let (node, doc, _) = side.as_mut().unwrap().inside();
    rt().block_on(async { (node.all_events().await, node.commits(doc).await.unwrap()) })
}

fn access(at: &Phone, who: Identifier) -> Option<Power> {
    let mut side = at.core.f7.lock().unwrap();
    let (node, doc, _) = side.as_mut().unwrap().inside();
    rt().block_on(node.hive.access_for_doc(who, doc)).unwrap()
}

/// Whatever `thief`'s keys open, in any of these mixes, of everything `others`
/// hold. `own` is what it knew before it heard of its removal. The mixes: as an
/// honest Keyhive would take it; the removals left out; only the key changes
/// added, with and without the ones that remove a key; and its live state.
fn attacker_opens(thief: &Phone, own: &Events, others: &[&Phone]) -> Hashes {
    let (_, mut commits) = everything(thief);
    let mut given = Events::new();
    for (events, more) in others.iter().map(|p| everything(p)) {
        given.extend(events);
        commits.extend(more);
    }
    let without = |drop: fn(&Event) -> bool| given.iter().filter(|e| !drop(e)).cloned().collect::<Events>();
    let removals = given.iter().filter(|e| removes_a_key(e)).count();
    assert!(removals > 0, "the events handed over do include a key removal");
    let mixes = [
        ("everything", given.clone()),
        ("no removals", without(|e| matches!(e, StaticEvent::Revoked(_)))),
        ("key changes only", without(|e| !matches!(e, StaticEvent::CgkaOperation(_)))),
        ("key changes less removed keys", without(|e| !matches!(e, StaticEvent::CgkaOperation(_)) || removes_a_key(e))),
        ("nothing more", vec![]),
    ];
    let seed: [u8; 32] = thief.seed.clone().try_into().unwrap();
    let mut all = Hashes::new();
    for (mix, extra) in mixes {
        let events = own.iter().cloned().chain(extra).collect();
        let opened = rt().block_on(async {
            let (node, _) = SyncNode::restore(&seed, Some(&thief.secrets), events, vec![]).await.unwrap();
            node.opens(&commits).await
        });
        println!("F-8: attacker {}, {mix}: opens {} of the thread's changes", thief.name, opened.len());
        all.extend(opened);
    }
    let mut side = thief.core.f7.lock().unwrap();
    let (node, _, _) = side.as_mut().unwrap().inside();
    all.extend(rt().block_on(async {
        node.hive.ingest_unsorted_static_events(given).await;
        node.opens(&commits).await
    }));
    all
}

/// Whether this event takes a key out of the thread. Keyhive doesn't export
/// the type it would be matched on, so this reads its debug form.
fn removes_a_key(e: &Event) -> bool {
    matches!(e, StaticEvent::CgkaOperation(op)
        if format!("{:?}", op.clone().verify().unwrap().payload()).contains("Remove {"))
}

fn clean(r: &F7Report) {
    assert_eq!((r.sealed, r.refused, r.pending), (0, 0, 0), "{}", r.done);
}

/// The plain case, with a third phone as the control and a fourth that joins
/// after the removal.
#[test]
#[ignore = "needs F6_RELAY"]
fn f8_a_removed_device_reads_nothing_new() {
    let mut room = Room::new();
    let (mut a, mut b, mut c) = (room.phone("iphone"), room.phone("android"), room.phone("tablet"));
    room.start(&mut a);
    let b_name = room.join(&mut a, &mut b);
    room.join(&mut a, &mut c);
    b.write("two, from android");
    b.sync(&room.link);
    a.sync(&room.link);
    a.write("three");
    a.sync(&room.link);
    b.sync(&room.link);
    let before = held(&a);
    assert_eq!(held(&b), before, "android has everything so far");

    let again = |device: &str| F7Step::Remove { device: device.into() };
    assert!(b.why(again(&b_name)).contains("only the device that started"));
    let ra = a.run(F7Step::Card).unwrap().report;
    assert_eq!(ra.removable.len(), 2, "android and the tablet; not itself, the relay or the document");
    assert!(!ra.removable.iter().any(|d| ra.device_prefix.contains(d.as_str())));
    assert!(a.why(again("")).contains("no such device"));
    assert!(a.why(again(&b_name[..12])).contains("no such device"), "part of a name isn't enough");

    let b_knew = everything(&b).0;
    remove(&mut a, &b_name);
    assert!(a.why(again(&b_name)).contains("no such device"), "a second tap does nothing");
    assert_eq!(a.relaunch().removable.len(), 1, "the tablet only, also after a relaunch");
    a.write("four, after the removal");
    clean(&a.sync(&room.link));
    clean(&c.sync(&room.link));
    c.write("five, from the tablet");
    c.sync(&room.link);
    let ra = a.sync(&room.link);
    clean(&ra);
    let expected = ["one", "two, from android", "three", "four, after the removal", "five, from the tablet"];
    assert_eq!(texts(&ra), expected, "the removed device's old message stays");

    // Android comes back. The relay has been restarted, so it isn't only
    // remembering.
    room.restart_relay();
    for _ in 0..2 {
        let r = b.sync(&room.link);
        assert!(r.done.contains("was removed"), "{}", r.done);
        assert_eq!(texts(&r), expected[..3], "it keeps what it had and gets nothing new");
        assert_eq!(everything(&b).1.len(), before.len(), "no new ciphertext either");
        b.relaunch();
    }
    assert!(b.why(note("android", "still here?")).contains("was removed"));

    // And with everything handed to it.
    assert_eq!(held(&a).difference(&before).count(), 2);
    assert_eq!(attacker_opens(&b, &b_knew, &[&a, &c]), before, "old changes open, new ones don't");
    assert_eq!(attacker_opens(&c, &everything(&c).0, &[&a]), held(&a), "control: the same search by a member opens all");

    // A phone added later reads it all, the removed device's message included.
    let mut d = room.phone("new phone");
    room.join(&mut a, &mut d);
    let r = d.sync(&room.link);
    assert_eq!(texts(&r), expected);
    clean(&r);
    for p in [&mut a, &mut c, &mut d] {
        p.sync(&room.link);
        assert_eq!(texts(&p.relaunch()), expected);
    }
}

/// What happens around the moment of removal, when not everyone has heard.
#[test]
#[ignore = "needs F6_RELAY"]
fn f8_before_everyone_has_heard() {
    let room = Room::new();
    let (mut a, mut b, mut c) = (room.phone("iphone"), room.phone("android"), room.phone("tablet"));
    room.start(&mut a);
    let b_name = room.join(&mut a, &mut b);
    room.join(&mut a, &mut c);
    b.sync(&room.link);
    let before = held(&a);

    // Removed on the iPhone, which hasn't synced: nobody else knows.
    remove(&mut a, &b_name);
    a.write("from the iphone, removal not sent yet");
    let hidden: Hashes = held(&a).difference(&before).copied().collect();
    c.write("from the tablet, unaware");
    c.sync(&room.link);
    let r = b.sync(&room.link);
    assert_eq!(texts(&r), ["one", "from the tablet, unaware"], "until the remover syncs, nothing has changed for it");

    // Android writes and changes its keys offline, before hearing of it.
    b.write("from android, too late");
    let b_late = held(&b).difference(&held(&c)).copied().collect::<Vec<_>>();
    rotate(&mut b);
    let b_knew = everything(&b).0;
    // So does the tablet: two key changes at once.
    rotate(&mut c);
    c.write("from the tablet, still unaware");
    let readable: Hashes = held(&c).union(&held(&b)).copied().collect();

    a.sync(&room.link);
    let r = b.sync(&room.link);
    assert!(r.done.contains("was removed"), "{}", r.done);
    c.sync(&room.link);
    let ra = a.sync(&room.link);
    assert!(!texts(&ra).contains(&"from android, too late"), "the relay took nothing from it");

    // Everyone has heard. From here on, nothing opens.
    a.write("from the iphone, all told");
    a.sync(&room.link);
    c.sync(&room.link);
    c.write("from the tablet, all told");
    c.sync(&room.link);
    clean(&a.sync(&room.link));
    clean(&c.sync(&room.link));
    assert_eq!(held(&a), held(&c));
    let opened = attacker_opens(&b, &b_knew, &[&a, &c]);
    assert!(opened.is_disjoint(&hidden), "the remover's own messages are safe at once, sent or not");
    assert_eq!(opened, readable, "only what was written by someone who hadn't heard");
    println!("F-8: written by a member who hadn't heard yet, and openable by the removed device: {}", opened.difference(&before).count() - b_late.len());

    // Its late message, passed on by some other way than the relay. Nobody
    // had built on it, so it doesn't count.
    let (judged, am) = deliver(&a, &b_knew, &everything(&b).1);
    assert_eq!((judged.applied, judged.refused), (0, 1), "refused");
    assert_eq!(am, held(&a));
}

/// A removed device's last message reaches one member, who answers it, and
/// another only later: the answer must not be lost.
#[test]
#[ignore = "needs F6_RELAY"]
fn f8_an_answer_to_a_late_message_survives() {
    let room = Room::new();
    let (mut a, mut b, mut c) = (room.phone("iphone"), room.phone("android"), room.phone("tablet"));
    room.start(&mut a);
    let b_name = room.join(&mut a, &mut b);
    room.join(&mut a, &mut c);
    remove(&mut a, &b_name);
    a.write("iphone, after the removal");
    b.sync(&room.link);
    b.write("android, unaware");
    b.sync(&room.link);
    c.sync(&room.link);
    // Until someone answers it, only those who took it in time show it.
    let ra = a.sync(&room.link);
    assert_eq!((texts(&ra), ra.refused), (vec!["one", "iphone, after the removal"], 1));
    let rc = c.sync(&room.link);
    assert!(texts(&rc).contains(&"android, unaware"));
    c.write("tablet, answering android");
    c.sync(&room.link);
    let ra = a.sync(&room.link);
    clean(&ra);
    let rc = c.sync(&room.link);
    clean(&rc);
    assert_eq!((texts(&ra), &ra.state), (texts(&rc), &rc.state), "the same thread on both");
    assert_eq!(ra.messages.len(), 4);
    a.write("iphone, later");
    assert!(!attacker_opens(&b, &everything(&b).0, &[&a, &c]).contains(held(&a).difference(&held(&c)).next().unwrap()));
}

/// Two ways around a removal: someone the device had let in on the quiet, and
/// a removal it signs itself to have its later messages counted.
#[test]
#[ignore = "needs F6_RELAY"]
fn f8_ways_around_a_removal() {
    let room = Room::new();
    let (mut a, mut b, mut x) = (room.phone("iphone"), room.phone("android"), room.phone("friend"));
    room.start(&mut a);
    let b_name = room.join(&mut a, &mut b);

    // The app lets only the starter add. Keyhive lets any member, at its own level.
    let x_card = x.run(F7Step::Card).unwrap().code.unwrap();
    let invite = {
        let mut side = b.core.f7.lock().unwrap();
        let (node, doc, _) = side.as_mut().unwrap().inside();
        rt().block_on(async {
            let who = node.meet(&unhex(&x_card)).await.unwrap();
            node.admit(who, doc, Power::Edit).await.unwrap();
        });
        format!("lfs-thread:{}", hex(&Identifier::from(doc).to_bytes()))
    };
    b.sync(&room.link);
    x.run(F7Step::Join { code: invite }).unwrap();
    assert_eq!(texts(&x.sync(&room.link)), ["one"], "it is in, and the starter was never asked");
    a.sync(&room.link);
    assert_eq!(access(&a, id(&x)), Some(Power::Edit));
    assert_eq!(a.run(F7Step::Card).unwrap().report.removable.len(), 2, "the starter sees the friend too");
    let before = held(&a);
    let (b_knew, x_knew) = (everything(&b).0, everything(&x).0);

    remove(&mut a, &b_name);
    assert_eq!((access(&a, id(&b)), access(&a, id(&x))), (None, None), "both are out");
    a.write("after the removal");
    a.sync(&room.link);
    for p in [&mut b, &mut x] {
        let r = p.sync(&room.link);
        println!("F-8: {}: {}", p.name, r.done);
        assert_eq!(texts(&r), ["one"]);
    }
    assert_eq!(attacker_opens(&b, &b_knew, &[&a, &x]), before);
    assert_eq!(attacker_opens(&x, &x_knew, &[&a, &b]), before);

    // Android, as a client that ignores its removal: it writes, and signs a
    // removal of the friend that names the new message.
    let commits = everything(&b).1;
    let doc = commits[0].0;
    let seed: [u8; 32] = b.seed.clone().try_into().unwrap();
    let (events, commits) = rt().block_on(async {
        let (node, _) = SyncNode::restore(&seed, Some(&b.secrets), b_knew, commits).await.unwrap();
        let mut am = AutoCommit::new();
        node.pull(doc, &mut am, false).await.unwrap();
        use automerge::transaction::Transactable as _;
        am.put(automerge::ROOT, "forged", true).unwrap();
        assert_eq!(node.push(doc, &mut am).await.unwrap(), 1, "an old client can still write, for itself");
        node.remove(id(&x), doc, &mut am).await.unwrap();
        (node.all_events().await, node.commits(doc).await.unwrap())
    });
    let (judged, _) = deliver(&a, &events, &commits);
    assert_eq!((judged.applied, judged.refused), (0, 1), "its own word for its own message isn't enough");
}

/// Added again, a device reads what it missed: a removal isn't a gap.
#[test]
#[ignore = "needs F6_RELAY"]
fn f8_added_again() {
    let room = Room::new();
    let (mut a, mut b) = (room.phone("iphone"), room.phone("android"));
    room.start(&mut a);
    let b_name = room.join(&mut a, &mut b);
    remove(&mut a, &b_name);
    a.write("while android was out");
    a.sync(&room.link);
    assert!(b.sync(&room.link).done.contains("was removed"));
    assert_eq!(texts(&b.relaunch()), ["one"]);
    let card = b.run(F7Step::Card).unwrap().code.unwrap();
    let r = a.run(F7Step::Add { code: card }).unwrap().report;
    assert_eq!(r.removable, [b_name.clone()], "it can be removed again");
    a.sync(&room.link);
    let r = b.sync(&room.link);
    clean(&r);
    assert_eq!(texts(&r), ["one", "while android was out"]);
    b.write("back");
    b.sync(&room.link);
    assert_eq!(a.sync(&room.link).messages.len(), 3);
}

/// Nothing written since the removal: the record the remover made is then the
/// only thing that vouches for the removed device's messages.
#[test]
#[ignore = "needs F6_RELAY"]
fn f8_a_new_device_right_after_a_removal() {
    let room = Room::new();
    let (mut a, mut b, mut d) = (room.phone("iphone"), room.phone("android"), room.phone("new phone"));
    room.start(&mut a);
    let b_name = room.join(&mut a, &mut b);
    b.write("two, from android");
    b.sync(&room.link);
    a.sync(&room.link);
    remove(&mut a, &b_name);
    room.join(&mut a, &mut d);
    let r = d.sync(&room.link);
    clean(&r);
    assert_eq!(texts(&r), ["one", "two, from android"]);
}

/// Change this phone's key in the thread, and keep the new secret.
fn rotate(p: &mut Phone) {
    p.secrets = {
        let mut side = p.core.f7.lock().unwrap();
        let (node, doc, _) = side.as_mut().unwrap().inside();
        rt().block_on(async {
            node.hive.force_pcs_update(doc).await.unwrap();
            node.secrets().await
        })
    };
}

/// Hand `to` these events and commits directly, and judge the result as a sync
/// would. Returns what happened and the changes its thread then has.
fn deliver(to: &Phone, events: &Events, commits: &[SavedCommit]) -> (crate::f6_sync::Pulled, Hashes) {
    let (mut all, mut held) = everything(to);
    all.extend(events.iter().cloned());
    held.extend(commits.iter().cloned());
    let seed: [u8; 32] = to.seed.clone().try_into().unwrap();
    let mut side = to.core.f7.lock().unwrap();
    let (_, doc, am) = side.as_mut().unwrap().inside();
    let mut am = am.clone();
    let judged = rt().block_on(async {
        let (node, _) = SyncNode::restore(&seed, Some(&to.secrets), all, held).await.unwrap();
        node.pull(doc, &mut am, true).await.unwrap()
    });
    (judged, am.get_changes(&[]).iter().map(|c| c.hash()).collect())
}

fn unhex(code: &str) -> Vec<u8> {
    let h = code.strip_prefix("lfs-device:").unwrap();
    (0..h.len()).step_by(2).map(|i| u8::from_str_radix(&h[i..i + 2], 16).unwrap()).collect()
}
