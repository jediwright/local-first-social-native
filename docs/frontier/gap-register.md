# Gap register

Gaps this app has found in the Ink & Switch local-first stack, Keyhive first. Each gap is worked around in the app where possible; see [`CHARTER.md`](CHARTER.md) for when a gap moves on to a local patch or an upstream pull request. Experiments that touch a gap are logged in [`frontier-log.md`](frontier-log.md) and cite it by number.

`main` pins Keyhive at `90fe4a51` (`keyhive_core`, `keyhive_crypto`); `frontier` moved to `35460ba` during F-1, `2bb83d6` in F-3 and the published 0.13.0 in F-4. File and line references below are at `90fe4a51` unless marked otherwise.

## Fields

Each gap records:

- **Gap:** what's missing or doesn't work, in one or two sentences.
- **Evidence:** file and line where it shows up, at the pinned version.
- **Latest Keyhive:** whether it still holds on Keyhive's current `main`, and when that was checked.
- **Workaround in the app:** what the app does instead today.
- **Possible fix:** the level (0, 1 or 2, as in the charter) and where the change would go.
- **Next step:** keep local · ask in `#keyhive` · open an issue · open a pull request.
- **Experiments:** the `F-n` entries that touched it.

---

## G-1 — Adding a member to a reloaded document fails

**Gap:** A document rebuilt from stored events has no group-encryption state, so adding a member at Read level or above fails with `CgkaError::NotInitialized`. The routes that would avoid this, reaching the document's group directly or `add_member_with_manual_content`, are crate-private.

**Evidence (at `90fe4a51`):**
- `keyhive_core/src/keyhive.rs` L524–529: `Keyhive::add_member` passes a document add to `Document::add_member`.
- `keyhive_core/src/principal/document.rs` L239–281: `Document::add_member` calls `add_cgka_members_from_prekeys` for readers and above.
- `document.rs` L122–125: `cgka_mut` returns `NotInitialized` when the state is missing.
- `document.rs` L88–93: `from_group` builds the document with `cgka: None`.
- `document.rs` L71: `Document.group` is `pub(crate)`.
- `keyhive_core/src/principal/group.rs` L482: `add_member_with_manual_content` is `pub(crate)`.

**Latest Keyhive:** Partly checked on 2026-09-28 against `main` at `35460ba`. `from_group` still sets `cgka: None`, and `Document.group` and `add_member_with_manual_content` are still crate-private. `keyhive.rs` and `document.rs` have changed a good deal since the pin (16 commits, several touching group encryption), so a full read is still needed before any patch.

**Workaround in the app:** The admin signs the delegation directly (`ceremony::issue_delegation_as_bytes`, `core/crates/lfs_core/src/ceremony.rs` L508) and the result is loaded through `ingest_unsorted_static_events`, the same path stored delegations already take. Added in Run 40.

**Possible fix:** A public way to add a delegation-only member to a reloaded document. Level 1 to test; upstream if Keyhive wants it.

**Next step:** Ask in `#keyhive` whether a public delegation-only add on a reloaded document is intended.

**At Keyhive 0.13.0 (F-4):** Fixed for the app. `Keyhive::add_member` works on a reloaded document, so this branch no longer signs the delegation by hand.

**Experiments:** F-4. F-1, related. With the document's group-encryption operations stored and replayed, a reloaded document does have that state (see G-3). Adding a member to such a document was not tested.

---

## G-2 — No way to build a signer from a seed

**Gap:** `MemorySigner` has no `from_seed`. To rebuild the device signer from its stored 32-byte seed, the app goes through `ed25519_dalek::SigningKey` and then converts. This is the one place the app names the signature curve directly.

**Evidence:**
- `keyhive_crypto/src/signer/memory.rs` L125 (at `90fe4a51`): the only route is `impl From<ed25519_dalek::SigningKey> for MemorySigner`.
- App side: `signer_from_seed`, `core/crates/lfs_core/src/groups.rs` L148.

**Latest Keyhive:** Checked on 2026-09-28 against `main` at `35460ba`. Still no `from_seed`; the same `From<SigningKey>` conversion is at the same line.

**Workaround in the app:** `signer_from_seed` builds the key with `ed25519-dalek` (already in the build through `keyhive_crypto`) and converts it.

**Possible fix:** A `MemorySigner::from_seed(&[u8; 32])` constructor in `keyhive_crypto`. With it, the app would no longer need to name the curve.

**Next step:** Ask in `#keyhive`.

**At Keyhive 0.13.0 (F-4):** Unchanged. Still no `from_seed`.

**Experiments:** none yet.

---

## G-3 — Group-encryption state isn't stored for reloaded documents

**Gap:** This is the app-side half of G-1. The app stores delegations and key events, not group-encryption state, so a document rebuilt from storage can't take part in content encryption. The current app doesn't need it. Phase 2 would, if reloaded documents need to encrypt content.

**Evidence:** Run 40 entry in `docs/phase0-observation-log.md`; the app's storage format tags in `core/crates/lfs_core/src/storage.rs` L27 and L36.

**Latest Keyhive:** Not applicable; this is an app design question. `cgka_members` and `merge_cgka_op` were already public at the pin; at `35460ba` both changed shape (`cgka_members` takes `&mut self`, `merge_cgka_op` takes an owner ID). The group-encryption operation type itself changed too, so a row storing those operations is tied to the Keyhive version that wrote it.

**Workaround in the app:** None yet. F-1 is trying the possible fix below on the `frontier` branch.

**Possible fix:** Store group-encryption operations as a new row type under a new format tag. Level 0, in the app. It would change the persistence-absence test (charter rule 3) and has consequences for sync.

**Next step:** Keep local. F-1 showed the fix works on `frontier` under stated conditions. It was parked until G-5's cause was settled, and was promoted on 2026-09-30 once F-2 settled it, so it's now a candidate for a fresh build on `main` that keeps the G-5 workaround. Whether the app adopts it also depends on Phase 2 deciding whether it needs content encryption on reloaded documents.

**Experiments:** F-1. At `35460ba`, a row holding a document's public events, group-encryption operations included (`keyhive.doc-events.bincode.v1`), rebuilds the document's encryption state on reload, given two conditions: the prekey events of members the device added are stored too (see G-5), and the device's current secrets are imported. Once the members' events are stored, the order of import and replay doesn't matter. Only a document's first encryption and an explicit key update change the secrets, so they have to be saved again after those; secrets saved earlier still read everything encrypted before the key update. Across restarts the device and a peer read old and new content, in the core and on an Android emulator and an iPhone (F-1 step 7), with no seed or secret on disk.

---

## G-4 — Stored bytes depend on Keyhive's internal format

**Gap:** Stored Keyhive data is `bincode` encoding of `keyhive_core`'s own types at the pinned version. Any upstream change to those types means migrating stored data.

**Evidence:** Format tags `keyhive.static-delegations.bincode.v1` and `keyhive.static-events.bincode.v1` (`core/crates/lfs_core/src/storage.rs` L27, L36); the consumer evidence notes in `docs/` measure what's stored and what a change would cost.

**Latest Keyhive:** Checked on 2026-09-29 against `35460ba`. The types behind both stored formats are unchanged. Rows written at `90fe4a51` decode and re-encode byte for byte at `35460ba`, and reload the same members at the same access levels (F-1 step 1). The group-encryption operation type did change, which matters for any row that stores those operations (see G-3).

**Workaround in the app:** Every row carries a format tag, so a future format can sit beside the old one and be migrated.

**Possible fix:** None needed now. Watch upstream, and compare the stored types whenever moving the pin is proposed.

**At Keyhive 0.13.0 (F-4):** This happened. Keyhive replaced `bincode` with its own canonical encoding, and a delegation now signs different content. A row stored earlier can't be converted, because the key that signed a document's first delegations is destroyed when the document is made, so nobody can sign them again. On this branch that means a new test identity. An app with real users would need a way to move people to a new identity. This is the "Long Now" ideal in Ink & Switch's [local-first essay](https://www.inkandswitch.com/essay/local-first/) ([overview](https://www.inkandswitch.com/local-first-software/)): people should still be able to open their data years later. Documents saved by Automerge are unaffected.

**Decision (2027-01-01):** When a new Keyhive version can't read the stored identity and groups, a person moves with a mover, not a converter, because a group's first permission can't be signed again.

- **The mover:** it reads the old data with the old Keyhive version, makes a new identity and new groups with the new version, and copies the content. It never changes the old data.
- **Linking old to new:** a note signed by an Admin key of the old identity or group links each old ID to its new one. When the kind of key changes, as Keyhive [plans for 2027](https://www.inkandswitch.com/keyhive/notebook/09/), each person gets new keys, and a note signed by both the old and the new key links them. Where both versions use the same kind of key, people keep the keys they hold.
- **When only some data is unreadable:** if the new version still reads the identity and groups, they stay, and only the data it can't read is carried over.
- **Practice on copies only:** the apps and data on the test devices stay as they are. The mover is tried on made-up data and on copies of the stored data, from 0.5 to 0.13. Only one copy is ever used for real.
- **A second test app:** a separate app, built from `frontier`'s code with its own app ID, is installed beside the original and opens a copy of its data. The move to 0.13 can be tested there without waiting for the new keys. Encrypted sync and device removal come along, but on `frontier` they still use a test identity of their own, so connecting them to the moved identity is a later step. This app is for testing only, and the original isn't replaced.
- **One real move:** `main` stays on `90fe4a51` until the app moves once, to a Keyhive release with the new keys, after that move has been tested. The old data is kept until then. This replaces the log's notes that `main` waits for Keyhive 0.13.0 (F-9 to F-11): encrypted sync and device removal reach `main` with that same release.
- **Not carried over:** permission history, and content the device can't open. Recovery from a lost device is separate.
- **Revisit if** the new keys slip well past early 2027 or their design changes, Keyhive adds support for reading older formats, or `main` needs a security fix that only a newer Keyhive has.

**Where it stands (2027-01-01):** The mover is built, and its code is in [a repo of its own](https://github.com/jediwright/keyhive-mover), published as a dated experiment. It moved a copy of the emulator's identity and its one group from 0.5 to 0.13, then a copy of the iPhone's, and this branch's own recovery code opened both results. Neither copy held documents, so moving documents has only been tested on made-up data.

**The second test app (F-12, F-13):** It is installed on the emulator and on the iPhone, beside the original app and this branch's app, and neither of those changed on either device. On each it opened that device's moved copy, recovered the identity and its group with a backup key, and still had both after two restarts.

**Decision (2027-01-01), connecting sync to the moved identity:** Encrypted sync and device removal use the person's own identity, not a separate test identity.

- **Members are people:** a thread's members are identities. A phone reads, writes and invites through the identity it belongs to, so linking or removing a phone happens once and applies to every thread.
- **The identity owns the thread:** a one-time key starts each thread in the identity's name and is discarded. Recover adds a phone to the identity only.
- **Who can change what:** a phone can add people at its own level or below, and remove those it added. Removing a phone from the identity takes a backup key. The app also asks for one to link a phone, which Keyhive itself doesn't require. On this branch, this replaces the rule that only an Admin adds or removes members.
- **One document per thread:** a thread's messages are copied into a new encrypted document without the old history, because the shared threads document keeps every other thread in its history. The original is kept.
- **Order of work:** the core part is built on `frontier` now, on Keyhive 0.13.0. Screens and device runs wait for a Keyhive release with the new keys. They run on two emulators first.
- **Revisit if** the new keys haven't been released by 2027-03-31, or Keyhive changes how identities or groups work.

**The core part (F-14):** It is built, and tested with made-up people on one machine, through Subduction's own relay. No screen uses it, and it hasn't run on a device or on moved data.

**Next step:** Check on 2027-03-31 whether Keyhive has released the new keys. After that come the screens, a run on two emulators, and then the iPhone. The evidence notes on stored data are already public.

**Experiments:** F-1, F-4, F-12, F-13, F-14.

---

## G-5 — A device's own event export leaves out members it knows only by contact card

**Gap:** Before exporting, Keyhive sorts each agent's prekey events with `KeyOp::topsort`, which starts only from prekey adds. A contact card carries a single prekey rotate, so a member the device knows only from its card has no add to start from, and its prekey event is silently left out of `static_events_for_agent`. A device rebuilt from its own export then refuses its delegation of that member, the encryption operations that depend on it stay pending, and no content can be read. Members introduced with a prekey add are exported and are unaffected.

**Evidence (at `35460ba` unless marked):**
- A reproduction against Keyhive alone: [`patches/G-5-repro.patch`](patches/G-5-repro.patch) adds one test file and changes no Keyhive code. Its output is in `evidence/G-5/run2.txt`.
  - `KeyOp::topsort` keeps a lone prekey add (1 in, 1 out) and drops a lone prekey rotate (1 in, 0 out).
  - With the member introduced by contact card, the device's export has no prekey event from the member. An instance rebuilt from that export, with the same signer and the device's secrets imported, fails with `UnknownAgent`, `PendingCgkaAuthorization` and `OutOfOrderOperation`, and reads fail with `KeyNotFound`. With the member introduced by a prekey add, the export carries the member's event and the rebuilt instance reads. Leaving the device's own prekey events out of the replay, as the app does, changes neither result.
  - The relay case from Keyhive issue #206 fails at the same version: the relay can't apply three of the sender's events and never learns of the member.
- `keyhive_core/src/principal/individual/op.rs` L37–68 (`KeyOp::topsort`), applied by `reachable_prekey_ops_for_agent` (`keyhive.rs` L1246, L1337–1339). `Keyhive::generate_contact_card` returns a rotate (`keyhive.rs` L345–354).
- In the app: F-1 runs 3 and 4 and step 7d show the same failure.
- On 2026-10-08, at `49c2e1d` and at Keyhive pull request #260 (`a691f34`, one commit on top of it): the same test file with the two cases that call `KeyOp::topsort` taken out, leaving seven, built against the same dependency versions at both commits. At `49c2e1d` the three cases that introduce the member by a prekey add pass, and the four that use a contact card fail as described above, the relay case included. At `a691f34` all seven pass: the member's prekey event is in the export, the rebuilt instance has nothing pending and reads, the relay applies all of the sender's events and sees the member's access, and the member reads through the relay. The output of these runs is not in this repository.
- On 2026-10-14, at `2bb83d6`, the merge of pull request #260: the same seven cases all pass, the relay case included, and Keyhive's own `keyhive_core` tests pass (275 pass, 0 fail, 3 ignored upstream; the 3 more than at `a691f34` are one new test each from pull requests #250 and #254 and the relay test added on #260). Output is in `evidence/F-3/step6-keyhive-repro.txt`, `step6-keyhive-suite.txt` and `step6-count-reconciliation.txt`.
- In the app at `2bb83d6` (F-3): with the stored member events left out, the restore has nothing pending and reads, in the core and on an Android emulator and an iPhone.

**Latest Keyhive:** Fixed in Keyhive on 2026-10-12: pull request #260 merged as `2bb83d6`. It removes the sort and returns every prekey event, and adds a test for the relay case (`1054adf`). At `2bb83d6` the app restores without its stored member events: the device's own export now carries the member it knows only by contact card (F-3). Keyhive's `main` has since moved past `2bb83d6` with a change to the stored group-encryption operations, and this branch moved to 0.13.0 in F-4. Before the fix, it was reproduced on 2026-10-08 at `49c2e1d`, the commit on Keyhive's `main` that pull request #260 is based on: with the two cases that call `KeyOp::topsort` set aside, three of the remaining seven reproduction cases pass and four fail, the same four as at `35460ba`.

**Workaround in the app:** Store the prekey event from each added member's contact card beside Keyhive's export, as the app already does for groups. This supplies the one event the sort leaves out, and the document replays completely (F-1 run 5). Redundant at `2bb83d6` (F-3); kept until a separate experiment removes it.

**Possible fix:** In Keyhive, `KeyOp::topsort` also starts from rotations whose earlier key isn't in the set. Tried at level 1 in a local Keyhive checkout at `35460ba` (F-2): [`patches/G-5-topsort-fix.patch`](patches/G-5-topsort-fix.patch) adds 10 lines and removes none. With it, all nine reproduction tests pass, the relay case included, and Keyhive's own `keyhive_core` tests still pass (269 pass, 0 fail, 3 already ignored upstream). Output is in `evidence/G-5/run3.txt` and `evidence/G-5/run3-suite.txt`. The change is Keyhive's to make; the app keeps its workaround (level 0) until Keyhive changes. If it does, the stored member events become redundant rather than wrong. A Keyhive maintainer took a different route in pull request #260, which removes the sort and returns every prekey event; if that merges, this patch isn't needed. Superseded: Keyhive took the route in #260, so `patches/G-5-topsort-fix.patch` no longer applies (the function it changes was removed). It stays as a record of F-2.

**Next step:** Commented on Keyhive issue #206 on 2026-09-29 with the reproduction and the version ([comment](https://github.com/inkandswitch/keyhive/issues/206#issuecomment-5902241890)); #206's sender also learns the member from a contact card, so the cause is likely the same. Followed up on 2026-09-30 with the tested fix and an offer to open a pull request ([comment](https://github.com/inkandswitch/keyhive/issues/206#issuecomment-5902559650)). A maintainer replied there on 2026-10-01 and opened [pull request #260](https://github.com/inkandswitch/keyhive/pull/260), which removes the sort instead of changing it. On 2026-10-08 the seven cases were run against that pull request at `a691f34`: all seven pass, the relay case included, and Keyhive's own `keyhive_core` tests pass (272 pass, 0 fail, 3 ignored upstream). The results are posted on the pull request. The pull request merged on 2026-10-12, and `frontier` moved to `2bb83d6` (F-3). At that version the stored member events are redundant. They stay until a separate experiment removes them and extends `cold_keys_are_exported_and_never_persisted`.

**Experiments:** F-1 (core runs 3 and 4; step 7d reproduces it on an Android emulator and an iPhone); F-2 (the fix, tested in Keyhive alone); F-3 (Keyhive moved to the merged fix; the app no longer needs the workaround).
