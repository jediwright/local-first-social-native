//! F-6 (frontier): two instances of the core, one real relay, one encrypted
//! document.
//!
//! The relay is Subduction's own `subduction_cli server` at the pinned
//! revision, run as a separate process on 127.0.0.1 with its data in a
//! temporary folder. Point `F6_RELAY` at the binary:
//!
//! `F6_RELAY=/path/to/subduction_cli cargo test -p lfs_core --features subduction f6_ -- --ignored --nocapture --test-threads=1`
//!
//! Every identity is made at run time (charter rule 5). Output carries counts
//! and shortened ids only.

use crate::docs::{Message, ThreadsDoc};
use crate::f1_device::short;
use crate::f6_sync::{tree, Pulled, SyncNode};
use crate::hive::rng;
use crate::runtime::rt;
use crate::{Core, DocKind};
use keyhive_core::principal::document::id::DocumentId;
use keyhive_crypto::identifier::Identifier;
use keyline::power::Power;
use rand::Rng as _;
use future_form::Sendable;
use sedimentree_core::blob::Blob;
use sedimentree_core::id::SedimentreeId;
use sedimentree_core::loose_commit::{id::CommitId, LooseCommit};
use std::future::{Future, IntoFuture};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};
use subduction_core::handshake::audience::Audience;
use subduction_core::peer::id::PeerId;
use subduction_core::policy::open::OpenPolicy;
use subduction_core::storage::memory::MemoryStorage;
use subduction_core::subduction::batch::AddOptions;
use subduction_core::subduction::builder::SubductionBuilder;
use subduction_core::timeout::call::CallTimeout;
use subduction_core::transport::message::MessageTransport;
use subduction_crypto::signer::memory::MemorySigner;
use subduction_websocket::timeout::FuturesTimerTimeout;
use subduction_websocket::tokio::client::TokioWebSocketClient;
use subduction_websocket::tokio::TokioSpawn;

const WAIT: Duration = Duration::from_secs(20);
/// Long enough to show something arriving that shouldn't: what is accepted
/// lands in well under a second here.
const SETTLE: Duration = Duration::from_millis(1500);
const FIRST: &str = "first message, written before anyone else was added";
const SECOND: &str = "second message, written after";
const REPLY: &str = "reply from the other instance";

pub(crate) struct Relay {
    child: Child,
    data: PathBuf,
    pub url: String,
    pub peer: PeerId,
}

impl Relay {
    pub(crate) fn start(dir: &Path) -> Self {
        Self::start_on(dir, 0)
    }

    /// Port 0 picks a free one. Started again on the same folder, the relay
    /// keeps its key and its data.
    pub(crate) fn start_on(dir: &Path, port: u16) -> Self {
        let bin = std::env::var("F6_RELAY").expect("set F6_RELAY to a subduction_cli binary");
        let (data, ready) = (dir.join("relay"), dir.join("ready"));
        let _ = std::fs::remove_file(&ready);
        let child = Command::new(bin)
            .args(["server", "--create-key-file", "--socket", &format!("127.0.0.1:{port}"), "--data-dir"])
            .arg(&data)
            .arg("--key-file")
            .arg(dir.join("relay.key"))
            .arg("--ready-file")
            .arg(&ready)
            .env("RUST_LOG", "warn")
            .stdout(Stdio::null())
            .spawn()
            .expect("start the relay");
        let text = wait_for_file(&ready);
        let get = |k: &str| text.lines().find_map(|l| l.strip_prefix(&format!("{k}="))).expect(k).to_string();
        let url = format!("ws://127.0.0.1:{}", get("port"));
        Self { child, data, url, peer: PeerId::new(unhex(&get("peer_id"))) }
    }

    pub(crate) fn port(&self) -> u16 {
        self.url.rsplit(':').next().unwrap().parse().unwrap()
    }

    fn id(&self) -> Identifier {
        Identifier::from_bytes(*self.peer.as_bytes()).unwrap()
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// One instance of the core with its own database, and its sync side.
struct Side {
    core: Core,
    handle: u64,
    sync: SyncNode,
    db: PathBuf,
    seed: [u8; 32],
}

impl Side {
    async fn new(dir: &Path, name: &str) -> Self {
        let db = dir.join(format!("{name}.sqlite"));
        let core = Core::new(db.to_string_lossy().into_owned()).unwrap();
        // Only the creator starts from the app's empty threads document. Two
        // instances that each made one would hold two unrelated `threads`
        // maps, and Automerge would keep only one of them.
        let handle = if name == "alice" {
            core.open_typed_doc("threads".into(), DocKind::Threads).unwrap()
        } else {
            core.load("threads".into(), automerge::AutoCommit::new().save()).unwrap()
        };
        let mut seed = [0u8; 32];
        rng().fill_bytes(&mut seed);
        Self { core, handle, sync: SyncNode::new(&seed).await.unwrap(), db, seed }
    }

    fn write(&self, who: &str, text: &str) {
        let mut doc: ThreadsDoc = self.core.get_threads(self.handle).unwrap();
        doc.threads.entry("t".into()).or_default().push(Message {
            message_id: text.into(),
            sender_id: who.into(),
            sent_at: "2026-12-31T00:00:00Z".into(),
            content: text.into(),
            ..Default::default()
        });
        self.core.put_threads(self.handle, doc).unwrap();
    }

    /// Every message this instance shows, sorted.
    fn texts(&self) -> Vec<String> {
        texts(&self.core, self.handle)
    }

    fn doc(&self) -> automerge::AutoCommit {
        self.core.with(self.handle, |o| Ok(o.doc.clone())).unwrap()
    }

    fn set_doc(&self, doc: automerge::AutoCommit) {
        self.core.with(self.handle, |o| Ok(o.doc = doc)).unwrap()
    }

    async fn push(&self, doc: DocumentId) -> Result<usize, crate::CoreError> {
        let mut am = self.doc();
        let n = self.sync.push(doc, &mut am).await;
        self.set_doc(am);
        n
    }

    async fn pull(&self, doc: DocumentId, check_author: bool) -> Pulled {
        let mut am = self.doc();
        let got = self.sync.pull(doc, &mut am, check_author).await.unwrap();
        self.set_doc(am);
        got
    }

    /// One pass over both kinds of traffic, then read what has arrived.
    async fn round(&self, relay: &Relay, doc: DocumentId) -> Pulled {
        let _ = self.sync.sync_keys(relay.peer).await;
        let _ = self.sync.sync_doc(relay.peer, doc).await;
        self.pull(doc, true).await
    }

    async fn knows(&self, who: Identifier) -> bool {
        self.sync.hive.has_agent(who).await.unwrap()
    }
}

fn texts(core: &Core, handle: u64) -> Vec<String> {
    let mut v: Vec<String> = match core.get_threads(handle) {
        Ok(d) => d.threads.into_values().flatten().map(|m| m.content).collect(),
        Err(_) => vec![], // nothing has arrived yet
    };
    v.sort();
    v
}

fn sorted(v: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = v.iter().map(|s| s.to_string()).collect();
    v.sort();
    v
}

async fn until<F: FnMut() -> Fut, Fut: Future<Output = bool>>(what: &str, mut check: F) {
    let start = Instant::now();
    while !check().await {
        assert!(start.elapsed() < WAIT, "never happened: {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    println!("F-6: {what} ({} ms)", start.elapsed().as_millis());
}

fn wait_for_file(path: &Path) -> String {
    let start = Instant::now();
    loop {
        match std::fs::read_to_string(path) {
            Ok(s) => return s,
            Err(_) if start.elapsed() < WAIT => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => panic!("{}: {e}", path.display()),
        }
    }
}

/// Written whole or not at all, so a reader never sees half of it.
fn put_file(path: &Path, text: &str) {
    let partial = path.with_extension("partial");
    std::fs::write(&partial, text).unwrap();
    std::fs::rename(&partial, path).unwrap();
}

pub(crate) fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex_vec(s: &str) -> Vec<u8> {
    (0..s.trim().len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap()).collect()
}

fn unhex(s: &str) -> [u8; 32] {
    unhex_vec(s).try_into().unwrap()
}

/// Every file under `dir`, with its bytes.
pub(crate) fn files(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = vec![];
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(files(&p));
        } else if let Ok(b) = std::fs::read(&p) {
            out.push((p, b));
        }
    }
    out
}

pub(crate) fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

/// A client that asks the relay for whatever it is told to. `SyncNode` won't
/// do: its own policy stops it asking for a document it isn't in, so its
/// silence says nothing about the relay.
async fn outsider_asks(relay: &Relay, ids: &[SedimentreeId]) -> Vec<bool> {
    let signer = MemorySigner::generate();
    let (node, _, listener, manager) = SubductionBuilder::new()
        .signer(signer.clone())
        .storage(MemoryStorage::new(), Arc::new(OpenPolicy))
        .spawner(TokioSpawn)
        .timer(FuturesTimerTimeout)
        .build::<Sendable, MessageTransport<TokioWebSocketClient>>();
    tokio::spawn(listener);
    tokio::spawn(manager);
    let (auth, a, b, c) =
        TokioWebSocketClient::new(relay.url.parse().unwrap(), signer, Audience::known(relay.peer)).await.unwrap();
    tokio::spawn(a.into_future());
    tokio::spawn(b.into_future());
    tokio::spawn(c.into_future());
    node.add_connection(auth.map(MessageTransport::new)).await.unwrap();
    let mut out = vec![];
    for id in ids {
        let blob = Blob::new(b"from an outsider".to_vec());
        let commit = LooseCommit::new(*id, CommitId::new([7; 32]), Default::default(), blob.meta()).unwrap();
        node.add(*id, (commit, blob), AddOptions::default()).await.unwrap();
        let (ok, _, errors) =
            node.sync_with_peer(&relay.peer, *id, false, CallTimeout::TimeoutMillis(5_000)).await.unwrap();
        assert!(errors.is_empty(), "the relay answered");
        let held = node.get_commits(*id).await.map_or(0, |c| c.len());
        assert_eq!(held, 1, "nothing but the outsider's own commit");
        out.push(ok);
    }
    out
}

/// Alice's document exists, is on the relay, and holds FIRST. Nobody else is
/// in it yet.
async fn alice_shares(relay: &Relay, alice: &Side) -> DocumentId {
    alice.sync.connect(&relay.url, relay.peer).await.unwrap();
    until("alice learns the relay's key", || alice.knows(relay.id())).await;
    alice.write("alice", FIRST);
    let doc = {
        let mut am = alice.doc();
        let doc = alice.sync.share(&mut am).await.unwrap();
        alice.set_doc(am);
        doc
    };
    alice.sync.admit(relay.id(), doc, Power::Relay).await.unwrap();
    println!("F-6: alice encrypted {} change(s) for {}", alice.push(doc).await.unwrap(), short(&doc));
    alice.sync.sync_keys(relay.peer).await.unwrap();
    until("the relay takes alice's ciphertext", || async {
        alice.sync.sync_doc(relay.peer, doc).await.unwrap_or(false)
    })
    .await;
    doc
}

/// The whole path, both ways, with a member added after the first message.
#[test]
#[ignore = "needs F6_RELAY"]
fn f6_two_instances_sync_one_encrypted_document() {
    let dir = tempfile::tempdir().unwrap();
    let relay = Relay::start(dir.path());
    rt().block_on(async {
        let (alice, bob) = (Side::new(dir.path(), "alice").await, Side::new(dir.path(), "bob").await);
        let doc = alice_shares(&relay, &alice).await;
        bob.sync.connect(&relay.url, relay.peer).await.unwrap();

        // New keys between the first message and Bob's arrival. He should
        // still read the first message: Keyhive hands a member the history.
        alice.sync.hive.force_pcs_update(doc).await.unwrap();
        let bob_id = alice.sync.meet(&bob.sync.card().await.unwrap()).await.unwrap();
        assert_eq!(bob_id, bob.sync.id());
        alice.sync.admit(bob_id, doc, Power::Edit).await.unwrap();
        alice.write("alice", SECOND);
        alice.push(doc).await.unwrap();
        alice.sync.sync_keys(relay.peer).await.unwrap();

        let got = std::cell::RefCell::new(Pulled::default());
        until("bob reads both messages, the one from before he joined included", || async {
            let p = bob.round(&relay, doc).await;
            if p.applied > 0 {
                *got.borrow_mut() = p;
            }
            bob.texts() == sorted(&[FIRST, SECOND])
        })
        .await;
        println!("F-6: bob's read: {:?}", got.borrow());

        // From here on nobody asks for a sync: subscriptions deliver.
        bob.write("bob", REPLY);
        bob.push(doc).await.unwrap();
        until("alice gets bob's reply without asking", || async {
            alice.pull(doc, true).await;
            alice.texts() == sorted(&[FIRST, SECOND, REPLY])
        })
        .await;

        // Both write before hearing from the other.
        alice.write("alice", "at the same time, alice");
        bob.write("bob", "at the same time, bob");
        alice.push(doc).await.unwrap();
        bob.push(doc).await.unwrap();
        let all = sorted(&[FIRST, SECOND, REPLY, "at the same time, alice", "at the same time, bob"]);
        until("both hold both concurrent messages", || async {
            alice.pull(doc, true).await;
            bob.pull(doc, true).await;
            alice.texts() == all && bob.texts() == all
        })
        .await;
        assert_eq!(alice.doc().get_heads(), bob.doc().get_heads(), "same document, same history");

        // Bob drops off, both write, he comes back.
        bob.sync.disconnect(relay.peer).await.unwrap();
        bob.write("bob", "bob, offline");
        bob.push(doc).await.unwrap();
        alice.write("alice", "alice, while bob is away");
        alice.push(doc).await.unwrap();
        tokio::time::sleep(SETTLE).await;
        bob.pull(doc, true).await;
        assert!(!bob.texts().contains(&"alice, while bob is away".to_string()), "bob really was offline");
        bob.sync.connect(&relay.url, relay.peer).await.unwrap();
        until("bob reconnects and both catch up", || async {
            bob.round(&relay, doc).await;
            alice.pull(doc, true).await;
            alice.texts().len() == 7 && alice.texts() == bob.texts()
        })
        .await;

        // The documents were synced through Core, so they save as always.
        for side in [&alice, &bob] {
            side.core.save(side.handle).unwrap();
            let again = Core::new(side.db.to_string_lossy().into_owned()).unwrap();
            let h = again.open_typed_doc("threads".into(), DocKind::Threads).unwrap();
            assert_eq!(texts(&again, h), side.texts(), "reads back from SQLite");
            let db = std::fs::read(&side.db).unwrap();
            assert!(!contains(&db, &side.seed), "no seed on disk");
        }

        // What the relay has: ciphertext, and no word of the messages.
        let held = alice.sync.blobs(doc).await;
        let stored = files(&relay.data);
        for (path, bytes) in &stored {
            for word in alice.texts() {
                assert!(!contains(bytes, word.as_bytes()), "plaintext in {}", path.display());
            }
        }
        for blob in &held {
            assert!(stored.iter().any(|(_, b)| contains(b, blob)), "the search does find stored ciphertext");
        }
        println!("F-6: relay holds {} file(s), all {} ciphertexts, no message text", stored.len(), held.len());
    });
}

/// Who gets in: an outsider, a member who may only relay, and one who may
/// read but not write.
#[test]
#[ignore = "needs F6_RELAY"]
fn f6_outsiders_relays_and_readers() {
    let dir = tempfile::tempdir().unwrap();
    let relay = Relay::start(dir.path());
    rt().block_on(async {
        let alice = Side::new(dir.path(), "alice").await;
        let (carol, dave) = (Side::new(dir.path(), "carol").await, Side::new(dir.path(), "dave").await);
        let doc = alice_shares(&relay, &alice).await;

        // An outsider who knows the document's id. The second id is the
        // control: the relay leaves zero-padded ids open to anyone.
        let mut open = [9u8; 32];
        open[16..].fill(0);
        let answers = outsider_asks(&relay, &[tree(doc), SedimentreeId::new(open)]).await;
        assert_eq!(answers, [false, true], "refused on the document, served on the open id");
        let _ = alice.sync.sync_doc(relay.peer, doc).await;
        assert_eq!(alice.sync.blobs(doc).await.len(), 1, "the outsider's commit went nowhere");
        println!("F-6: the relay refuses an outsider, both ways; an open (zero-padded) id it serves");

        // Dave may relay, as the relay itself may: ciphertext, no key.
        dave.sync.connect(&relay.url, relay.peer).await.unwrap();
        let id = alice.sync.meet(&dave.sync.card().await.unwrap()).await.unwrap();
        alice.sync.admit(id, doc, Power::Relay).await.unwrap();
        alice.sync.sync_keys(relay.peer).await.unwrap();
        until("dave holds the ciphertext", || async {
            dave.round(&relay, doc).await;
            dave.sync.blobs(doc).await.len() == 1
        })
        .await;
        tokio::time::sleep(SETTLE).await;
        let p = dave.round(&relay, doc).await;
        assert_eq!((p.applied, p.sealed), (0, 1));
        println!("F-6: a relay-level member can't open it: {p:?}");

        // Carol may read.
        carol.sync.connect(&relay.url, relay.peer).await.unwrap();
        let id = alice.sync.meet(&carol.sync.card().await.unwrap()).await.unwrap();
        alice.sync.admit(id, doc, Power::Read).await.unwrap();
        alice.write("alice", SECOND);
        alice.push(doc).await.unwrap();
        alice.sync.sync_keys(relay.peer).await.unwrap();
        until("carol reads", || async {
            carol.round(&relay, doc).await;
            carol.texts() == sorted(&[FIRST, SECOND])
        })
        .await;

        // Carol writes anyway.
        carol.write("carol", "carol may not write this");
        println!("F-6: a reader encrypting: {:?}", carol.push(doc).await);
        let before = alice.sync.blobs(doc).await.len();
        let _ = carol.sync.sync_doc(relay.peer, doc).await;
        tokio::time::sleep(SETTLE).await;
        let _ = alice.sync.sync_doc(relay.peer, doc).await;
        println!("F-6: alice received {} commit(s) from a reader", alice.sync.blobs(doc).await.len() - before);
        println!("F-6: alice's read with the author check: {:?}", alice.pull(doc, true).await);
        assert_eq!(alice.texts(), sorted(&[FIRST, SECOND]), "a reader's change must not land");

        let mut copy = alice.doc();
        let unchecked = alice.sync.pull(doc, &mut copy, false).await.unwrap();
        println!("F-6: the same read without it: {unchecked:?}");
    });
}

/// The same exchange between two operating system processes, each a separate
/// copy of the core, with only the relay and an invite between them.
#[test]
#[ignore = "needs F6_RELAY"]
fn f6_two_processes() {
    let dir = tempfile::tempdir().unwrap();
    let relay = Relay::start(dir.path());
    let spawn = |role: &str| {
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "f6_tests::f6_child", "--ignored", "--nocapture"])
            .env("F6_ROLE", role)
            .env("F6_DIR", dir.path())
            .env("F6_URL", &relay.url)
            .env("F6_PEER", hex(relay.peer.as_bytes()))
            .spawn()
            .unwrap()
    };
    let (mut a, mut b) = (spawn("alice"), spawn("bob"));
    let (a, b) = (a.wait().unwrap(), b.wait().unwrap());
    assert!(a.success() && b.success(), "alice {a}, bob {b}");
    let read = |n: &str| {
        let c = Core::new(dir.path().join(format!("{n}.sqlite")).to_string_lossy().into_owned()).unwrap();
        let h = c.open_typed_doc("threads".into(), DocKind::Threads).unwrap();
        texts(&c, h)
    };
    assert_eq!(read("alice"), sorted(&[FIRST, SECOND, REPLY]));
    assert_eq!(read("bob"), read("alice"));
    println!("F-6: two processes ended with the same document in their own databases");
}

/// Not a test of its own: the body of each process above.
#[test]
#[ignore = "run by f6_two_processes"]
fn f6_child() {
    let Ok(role) = std::env::var("F6_ROLE") else { return };
    let env = |k: &str| std::env::var(k).unwrap();
    let dir = PathBuf::from(env("F6_DIR"));
    let (url, peer) = (env("F6_URL"), PeerId::new(unhex(&env("F6_PEER"))));
    let relay_id = Identifier::from_bytes(*peer.as_bytes()).unwrap();
    println!("F-6: {role} is process {}", std::process::id());
    rt().block_on(async {
        let me = Side::new(&dir, &role).await;
        me.sync.connect(&url, peer).await.unwrap();
        // The invite is out of band, as a QR code would be: Bob's contact
        // card one way, the document's id the other.
        let doc = if role == "alice" {
            until("alice learns the relay's key", || me.knows(relay_id)).await;
            me.write("alice", FIRST);
            let mut am = me.doc();
            let doc = me.sync.share(&mut am).await.unwrap();
            me.set_doc(am);
            me.sync.admit(relay_id, doc, Power::Relay).await.unwrap();
            me.push(doc).await.unwrap();
            let bob = me.sync.meet(&unhex_vec(&wait_for_file(&dir.join("card")))).await.unwrap();
            me.sync.admit(bob, doc, Power::Edit).await.unwrap();
            me.write("alice", SECOND);
            me.push(doc).await.unwrap();
            put_file(&dir.join("doc"), &hex(tree(doc).as_bytes()));
            doc
        } else {
            put_file(&dir.join("card"), &hex(&me.sync.card().await.unwrap()));
            let doc = Identifier::from_bytes(unhex(&wait_for_file(&dir.join("doc")))).unwrap().into();
            until("bob reads both messages", || async {
                let _ = me.sync.sync_keys(peer).await;
                let _ = me.sync.sync_doc(peer, doc).await;
                me.pull(doc, true).await;
                me.texts() == sorted(&[FIRST, SECOND])
            })
            .await;
            me.write("bob", REPLY);
            me.push(doc).await.unwrap();
            doc
        };
        until(&format!("{role} holds all three"), || async {
            let _ = me.sync.sync_keys(peer).await;
            let _ = me.sync.sync_doc(peer, doc).await;
            me.pull(doc, true).await;
            me.texts() == sorted(&[FIRST, SECOND, REPLY])
        })
        .await;
        me.core.save(me.handle).unwrap();
        // Stay until the other side has everything too.
        put_file(&dir.join(format!("{role}.done")), "");
        wait_for_file(&dir.join(if role == "alice" { "bob.done" } else { "alice.done" }));
    });
}

/// Two things sync would trip over: the first is fixed from F-7 on, the
/// second is why only one device starts a thread. No relay needed.
#[test]
fn f6_what_the_app_must_change() {
    // 1. Until F-7 the app's Keyhive named a change by 32 bare bytes;
    //    Subduction's `ChangeId` puts a length in front. A revocation carries
    //    change ids. The bare ones stay here as the control.
    //    `keeps` is whether a removed member still has access in a Keyhive
    //    built the relay's way, given the app's own events.
    use keyhive_codec::traits::Encode as _;
    use subduction_keyhive::{runtime::init_sendable_keyhive, KeyhiveAccess};
    use keyhive_core::content::heads::ContentHeads;
    use keyhive_core::keyhive::Keyhive;
    use keyhive_crypto::signer::memory::MemorySigner as KeySigner;
    let gen = || KeySigner::generate(&mut rng());
    async fn keeps<T, C, L, R, K>(a: Keyhive<Sendable, KeySigner, T, Vec<u8>, C, L, R, K>, first: T, heads: Vec<T>) -> bool
    where
        T: keyhive_content::reference::ContentRef,
        C: keyhive_content::store::CiphertextStore<Sendable, T, Vec<u8>>
            + keyhive_content::store::CiphertextStoreExt<Sendable, T, Vec<u8>>
            + Clone,
        L: keyhive_core::listener::membership::MembershipListener<Sendable, T>,
        R: rand::CryptoRng,
        K: keyline::contract::Keyline<Sendable, RetentionWatermark = ContentHeads<T>>,
        K::Error: Send + std::marker::Sync + 'static,
    {
        let gen = || KeySigner::generate(&mut rng());
        let b = crate::hive::new_hive(gen()).await.unwrap();
        let card = b.generate_contact_card().await.unwrap();
        let who = Identifier::from(a.receive_contact_card(&card).await.unwrap());
        let doc = a.generate_doc(vec![], nonempty::nonempty![first]).await.unwrap();
        a.add_member(who, doc, Power::Read).await.unwrap();
        let (relay, _, _) = init_sendable_keyhive(gen()).await.unwrap();
        let events = || async {
            let all = a.static_events_for_agent(a.id()).await.unwrap();
            all.into_values().map(|e| e.encode().into_bytes()).collect::<Vec<_>>()
        };
        relay.ingest_events(events().await).await.unwrap();
        assert_eq!(relay.access_for_doc(who, doc).await.unwrap(), Some(Power::Read));
        a.set_content_heads(doc, heads).await.unwrap();
        a.revoke_member(who, true, doc).await.unwrap();
        assert_eq!(a.access_for_doc(who, doc).await.unwrap(), None);
        relay.ingest_events(events().await).await.unwrap();
        relay.access_for_doc(who, doc).await.unwrap().is_some()
    }
    let change = |n| crate::hive::content_ref([n; 32]);
    let (app, bare) = rt().block_on(async {
        let bare: Keyhive<Sendable, _, [u8; 32], Vec<u8>, _, _, _, _> = Keyhive::generate(
            gen(),
            keyhive_content::store::memory::MemoryCiphertextStore::new(),
            keyhive_core::listener::no_listener::NoListener,
            keyline_memory::MemoryKeyline::new(),
            rng(),
        )
        .await
        .unwrap();
        (
            keeps(crate::hive::new_hive(gen()).await.unwrap(), change(1), vec![change(2)]).await,
            keeps(bare, [1; 32], vec![[2; 32]]).await,
        )
    });
    println!("F-7: removed, but still in at a relay: the app's labels {app}; 32 bare bytes, as before {bare}");
    assert_eq!((app, bare), (false, true));

    // 2. Each instance that opens a new threads document makes its own empty
    //    one. Joined later, one side's messages drop out of view.
    let dir = tempfile::tempdir().unwrap();
    let open = |n: &str| {
        let c = Core::new(dir.path().join(n).to_string_lossy().into_owned()).unwrap();
        let h = c.open_typed_doc("threads".into(), DocKind::Threads).unwrap();
        let mut d = c.get_threads(h).unwrap();
        d.threads.insert(n.into(), vec![Message { content: n.into(), ..Default::default() }]);
        c.put_threads(h, d).unwrap();
        (c, h)
    };
    let ((a, ha), (b, hb)) = (open("a"), open("b"));
    let mut other = b.with(hb, |o| Ok(o.doc.clone())).unwrap();
    a.with(ha, |o| o.doc.merge(&mut other).map(|_| ()).map_err(|e| crate::CoreError::Automerge(e.to_string()))).unwrap();
    println!("F-6: two separately opened threads documents, joined, show {} of 2 messages", texts(&a, ha).len());
    assert_eq!(texts(&a, ha).len(), 1);
}
