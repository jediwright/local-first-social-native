# Frontier log

One entry per experiment on the `frontier` branch. How experiments run and the checks each one ends with are in [`CHARTER.md`](CHARTER.md). Gaps found in Keyhive or the wider stack go in [`gap-register.md`](gap-register.md) and are linked from here by their `G-n` number.

Entries are added in order and not rewritten afterward. If a later experiment changes what an earlier one found, add a new entry that says so.

## Entry template

```
exp:          F-<n> — <short name>
date:         <YYYY-MM-DD, America/New_York>
base:         frontier@<short hash> · keyhive <pinned rev> (+ local patch patches/<G-n>.patch, if any)
question:     <one line: what this experiment is trying to find out>
tried:        <what was built or changed>
result:       <what broke and what held; broken states saved under evidence/F-<n>/>
gap:          <G-n, or none>
outcome:      promote | park | drop — <one line on why>
checks:       gitleaks <clean | findings> · cargo audit <clean | notes> ·
              cold_keys_are_exported_and_never_persisted <pass; extended? yes/no> ·
              keyhive version recorded <yes> · app IDs unchanged <yes>
```

Notes on the fields:

- **base:** the commit the experiment started from, plus the exact Keyhive version in use.
- **result:** say what failed as well as what worked. Screenshots and captured output go in `evidence/F-<n>/`, with key material removed and fingerprints shortened to prefixes.
- **checks:** all five must pass before the outcome is recorded.

## Entries

```
exp:          F-1 — encrypted content on a document rebuilt from storage
date:         2026-09-29
base:         frontier@23c7373 · keyhive 35460ba1 (moved from 90fe4a51 in step 1; no local patch)
question:     Can the app keep reading and writing encrypted Keyhive documents after a
              restart, without storing key secrets unprotected?
tried:        1. Moved keyhive_core and keyhive_crypto from 90fe4a51 to 35460ba1, Keyhive's
                 current main and 16 commits later, and fixed the build. Checked that rows
                 stored at 90fe4a51 decode, re-encode byte for byte, and reload the same
                 members at the same access levels.
              2. Added a stored row type, keyhive.doc-events.bincode.v1, holding a document's
                 public events, its group-encryption operations included. With test
                 identities, a device made a document, shared it with a second member,
                 encrypted content, and stored the row.
              3. Rebuilt the device from storage and replayed the row in several ways, one
                 change at a time:
                 a. without the device's secrets;
                 b. keeping the device's own key events in the replay, then importing its
                    secrets after the replay;
                 c. importing the device's secrets before the replay;
                 d. as c, and also storing the added member's key event, taken from its
                    contact card, beside Keyhive's own export for the device;
                 e. as d, across two restarts with a key update between them, restoring
                    secrets saved before the update and then secrets saved after it.
              4. After a reload without secrets, had the device issue a key update.
              5. After a replay, imported the device's exported secrets and retried reading.
              6. Extended cold_keys_are_exported_and_never_persisted to write the new row and
                 check that no seed or secret reaches the database. Every run also checked the
                 store file for the seed and each exported secret. Identifiers in the test
                 output and evidence were shortened to prefixes.
              7. Kept the device's secrets in each platform's protected storage in the app,
                 debug builds only: wrapped under an AndroidKeyStore key on the Android
                 emulator (software-backed there), and as Keychain items, class
                 WhenUnlockedThisDeviceOnly, on an iPhone 17 Pro. After every change the app
                 saved the secrets, then committed the rows; on relaunch it restored the
                 secrets before replay. On both devices, staged the failures: each replay mode
                 from step 3, rows committed without re-saving the secrets (after a write, and
                 after a key update), and secrets saved without committing the rows, each
                 followed by a kill and relaunch. Checked that nothing F-1 compiles into a
                 release build, and that no plaintext test content reaches the device store.
result:       Held:
              - Rows written at 90fe4a51 read back unchanged at 35460ba1 (step 1).
              - With the added member's key event stored beside Keyhive's export and the
                device's current secrets imported, a device rebuilt from storage reads content
                written before and after restarts, in the core (3d, 3e) and on both devices
                (7a, 7b). The order of import and replay doesn't matter then: importing after
                replay works as well as before (7c on both devices).
              - Only a document's first encryption and an explicit key update change the
                secrets; ordinary writes don't (7b, 7f write). Secrets saved before a key
                update read everything encrypted before it and nothing after it (3e, 7f
                rotate, extra run).
              - Saving the secrets before committing the rows survives a kill between the two
                (7e). Committing the rows first fails only when a key update landed unsaved
                (7f rotate).
              - No seed or secret in any store file; the extended key-safety test passes
                (step 6); no plaintext test content in either device store.
              Broke:
              - Without the device's secrets at replay (3a, 4, 5; 7c on both devices), or with
                them imported after replay while the member's key event was missing (3b), the
                encryption state doesn't rebuild: the device's own group-encryption operations
                stay pending (UnknownInvitePrekey, UnexpectedInitialOperation,
                OutOfOrderOperation; all of them, 4 at cgka 4 on Android and 5 at cgka 5 on
                the iPhone), reads fail with KeyNotFound, and a key update fails.
              - Without the member's key event, the device refuses its own delegation of the
                member (UnknownAgent), the member's add waits (PendingCgkaAuthorization), and
                reads fail (3c; 7d on both devices). This is G-5.
              Notes: each restore builds a fresh hive holding 7 new key pairs of its own, so
              the exported count grows by 7 per relaunch without affecting reads. Protection:
              software-backed AndroidKeyStore on the emulator; on the iPhone, Keychain items of
              class WhenUnlockedThisDeviceOnly, Secure Enclave present, passcode set.
              Evidence: evidence/F-1/ (steps2-5-core*, step7-android-*, step7-ios-*).
gap:          G-3, G-4, G-5
outcome:      park — works under the stated conditions, but depends on the G-5 workaround;
              promote once G-5's cause is settled by a Keyhive-only reproduction
checks:       gitleaks clean (76 commits) · cargo audit clean: no vulnerabilities; 4 allowed
              warnings (bincode, derivative, paste unmaintained; lru unsound), all also on
              main · cold_keys_are_exported_and_never_persisted pass; extended yes (steps 6
              and 7) · keyhive version recorded yes (keyhive_core, keyhive_crypto and beekem
              at 35460ba1; crates.io keyhive_core 0.5.0 locked only for the optional
              subduction feature, not in the default build) · app IDs unchanged yes
```

```
exp:          F-2 — G-5's cause, tested with a local change to Keyhive
date:         2026-09-30
base:         frontier@be2b685 · keyhive 35460ba1 (+ local patch patches/G-5-topsort-fix.patch,
              with patches/G-5-repro.patch; in a Keyhive checkout only, no app code)
question:     Is KeyOp::topsort leaving out a contact card's lone rotate the whole cause of G-5?
tried:        In a local Keyhive checkout at 35460ba1, changed KeyOp::topsort to also start from
              rotations whose earlier key isn't in the set (10 lines added, none removed). Reran
              the G-5 reproduction and all of keyhive_core's own tests. No app code or app build
              changed.
result:       Held:
              - All 9 reproduction tests pass; 4 failed without the change. The sort keeps a
                card's lone rotate (1 in, 1 out). The device's export carries the key event of a
                member introduced by contact card. An instance rebuilt from that export applies
                every event (0 pending), the member has Edit, and content decrypts.
              - The relay case from Keyhive issue #206: the relay applies all of the sender's
                events (0 pending), learns the member, and the member reads.
              - keyhive_core's own tests: 269 pass, 0 fail, 3 already ignored upstream.
              Broke: nothing.
              Evidence: evidence/G-5/run3.txt, evidence/G-5/run3-suite.txt.
gap:          G-5
outcome:      park — the fix belongs in Keyhive, not this app; offered on #206; the app keeps its
              workaround until Keyhive changes
checks:       gitleaks clean (80 commits) · cargo audit clean: no vulnerabilities; 4 allowed
              warnings, unchanged from F-1 · cold_keys_are_exported_and_never_persisted pass;
              extended no (no app change) · keyhive version recorded yes (35460ba1; the patch
              applied only in a local Keyhive checkout, not in the app's build) · app IDs
              unchanged yes
```

```
exp:          F-1 — outcome revised: promote
date:         2026-09-30
base:         frontier@be2b685 · keyhive 35460ba1 (no local patch in the app)
question:     F-1 was parked until G-5's cause was settled. Is it settled?
tried:        Nothing new in the app. F-2 tested the cause in Keyhive alone.
result:       G-5's cause is KeyOp::topsort leaving out a contact card's lone rotate; one change
              to the sort clears every failing case (F-2). The app's workaround, storing each
              added member's contact-card event beside Keyhive's export, supplies exactly the
              event the sort leaves out. If Keyhive fixes the sort, those stored events become
              redundant, not wrong.
gap:          G-3, G-5
outcome:      promote — the condition F-1 was parked on is met; a fresh build on main would keep
              the workaround and cite G-5 and Keyhive issue #206
checks:       gitleaks clean (80 commits) · cargo audit clean: no vulnerabilities; 4 allowed
              warnings, unchanged from F-1 · cold_keys_are_exported_and_never_persisted pass;
              extended no (no app change) · keyhive version recorded yes (35460ba1; the patch
              applied only in a local Keyhive checkout, not in the app's build) · app IDs
              unchanged yes
```

```
exp:          F-3 — Keyhive moved to the G-5 fix
date:         2026-10-14
base:         frontier@3fc4f0e · keyhive 35460ba1 → 2bb83d6 (no local patch)
question:     At 2bb83d6, does the app build, do its stored rows load, and does Keyhive's own
              export now carry members the device knows only by contact card?
tried:        1. At 35460ba1, extended the cross-version check. Besides the identity rows, it
                 now writes and reloads one group row pair with two grants, and the F-1
                 document rows (events, member key events, stored ciphertexts) after a write,
                 a key update and a write. The test identities' seeds and secrets it needs to
                 read them back are kept outside the repository. Wrote the rows, and ran the
                 step 7 dry run as the baseline.
              2. Moved keyhive_core, keyhive_crypto and beekem from 35460ba1 to 2bb83d6, the
                 merge of Keyhive pull request #260, and fixed the build.
              3. Read the rows written at 35460ba1 with the build at 2bb83d6.
              4. Ran the full lfs_core suite.
              5. Reran the step 7 dry run, and made it assert that a restore leaving out the
                 stored member key events has nothing pending and reads.
              6. In a Keyhive checkout at 2bb83d6, ran the seven-case G-5 reproduction and
                 all of keyhive_core's own tests.
              7. On the Android emulator and the iPhone 17 Pro, installed the new build over
                 the F-1 install and relaunched, then ran 7a, 7b and 7d from fresh setups.
              The stored member key events (the G-5 workaround) were kept throughout.
result:       Held:
              - The build broke only where expected: Keyhive now takes nonempty 0.12, and the
                app passed a 0.10 NonEmpty to generate_doc at four sites. Moving the app's
                direct nonempty to 0.12 fixed it. One package added to the lockfile,
                keyhive_codec 0.1.0; none removed (step 2).
              - Rows written at 35460ba1 load at 2bb83d6. The identity rows, the group row
                pair, and the document's events, member key-event and ciphertext rows all
                decode and re-encode byte for byte; the group has the same three members at
                the same levels; the document replays with nothing pending and all three
                stored contents decrypt (step 3). On both devices, the document F-1 left
                there reads exactly as it did at 35460ba1, including a read F-1 broke on
                purpose.
              - lfs_core: 50 pass, 0 fail, 12 ignored, as at 35460ba1, including the grant
                and revoke, group reload, recovery and key-safety tests (step 4).
              - G-5 is fixed for the app. With the stored member key events left out, the
                device's own export now carries the member it knows only by contact card:
                the restore has nothing pending and reads, in the core (step 5) and on both
                devices (7d). At 35460ba1 the same restore left 3 events pending and failed
                with KeyNotFound (step 1). The other restore modes behave as before.
              - In Keyhive alone at 2bb83d6, all seven reproduction cases pass, the relay
                case included. keyhive_core: 275 pass, 0 fail, 3 ignored upstream, not
                counting the seven. The 3 more than at a691f34 are one new test each from
                pull requests #250 and #254 and the relay test added on #260 (step 6).
              Broke: nothing in the app. The first 7d attempt on the Android emulator closed
              the app before setup while an emulator system service was crash-looping; it was
              rerun from a clear, and both attempts are kept.
              Not followed: Keyhive's main moved to 585e6fc (keyhive_core 0.7.0, beekem 0.5.0)
              on 2026-10-13. Those merges add fields to the group-encryption operations that
              the document-events row stores, so that row will very likely not decode there.
              Moving past 2bb83d6 is a separate experiment.
              Evidence: evidence/F-3/.
gap:          G-5
outcome:      promote — the app builds and its stored rows load at 2bb83d6, and Keyhive's own
              export now carries what the G-5 workaround stores; the workaround stays until a
              separate experiment removes it
checks:       gitleaks clean (87 commits) · cargo audit: 4 advisories in rustls 0.23.45
              (RUSTSEC-2026-0346 to -0349, published 2026-10-14), looked at. The same version
              is on main and was here before this experiment, reached through reqwest (and
              iroh/quinn under the optional subduction feature). None applies as built: the
              app has no custom TLS session store (0346), configures no ECH (0347), doesn't
              compile the brotli feature (0348), and uses the ring provider, which offers no
              post-quantum group to lose (0349). Fixed in 0.23.46; to be moved separately, on
              both branches. Allowed warnings: the 4 from F-1 and F-2, plus yoke-derive 0.8.3
              yanked, also on main. None from keyhive_codec or nonempty 0.12 ·
              cold_keys_are_exported_and_never_persisted pass; extended no · keyhive version
              recorded yes (keyhive_core, keyhive_crypto and beekem at 2bb83d6; no local
              patch) · app IDs unchanged yes
```

```
exp:          F-4 — move Keyhive to 0.13.0, the version Subduction asks for
date:         2026-12-31
base:         frontier@60a0754 · keyhive 2bb83d6 (moved to the published 0.13.0 in step 1; no
              local patch)
question:     Does the app build and pass its tests on Keyhive 0.13, and what happens to
              what it has already stored?
tried:        1. Moved keyhive_core to 0.13.0 with its companion crates, from crates.io
                 instead of git. Added keyline, keyline_memory, keyhive_content and
                 keyhive_codec; removed the direct beekem. Moved the optional Subduction
                 crates to 1fe0c60, samod to 0.16, rand to 0.10 and ed25519-dalek to 3.
                 Automerge stays at 0.12, which samod and autosurgeon need.
              2. Fixed the build. Keyhive's types and stored encoding now live in one new
                 file, hive.rs. Stored Keyhive rows got new tags, .kh.v1.
              3. Ran the lfs_core suite and the eight F-1 encrypted-content tests.
              4. Opened a database written at 2bb83d6.
              5. Compared the generated Kotlin and Swift bindings with the ones from before the move.
result:       Held:
              - lfs_core: 50 pass, 0 fail, 12 ignored, as before the move. The eight F-1
                tests pass (step 3).
              - It builds with and without the subduction feature. The lockfile goes from
                550 packages to 537.
              - The generated bindings are identical, so neither shell needs a change
                (step 5).
              - G-1 is fixed for the app: adding a member to a reloaded document works, and
                the hand-signing workaround is gone.
              Broke:
              - Nothing Keyhive stored at 2bb83d6 can be read or converted (G-4). The app
                refuses the old identity by its tag and changes no row, but it also refuses
                to make a new identity while the old rows are there. Clearing the app's data
                or reinstalling it is the way forward here. The Automerge profile in the
                same file still reads.
              - A device must open a document's earlier content before it writes content
                that follows it. The app already does; one F-1 test had to.
              Not run: Android and iOS builds, and either device. Keyhive 0.14 and 0.15 were
              not tried.
              Evidence: evidence/F-4/.
gap:          G-1, G-4
outcome:      park — holds in the core; needs a run on both devices before it can be promoted
checks:       gitleaks clean · cargo audit: 0 vulnerabilities, 5 allowed
              warnings, one fewer than before the move (derivative is gone; basic-toml,
              bincode, chrono and paste unmaintained, lru unsound) ·
              cold_keys_are_exported_and_never_persisted pass; extended no · keyhive version
              recorded yes (keyhive_core 0.13.0; no local patch) · app IDs unchanged yes
```

```
exp:          F-5 — Keyhive 0.13.0 on both devices
date:         2026-12-31
base:         frontier@1c993e3 · keyhive 0.13.0 (from crates.io; no local patch)
question:     Does what F-4 found in the core hold in the app on both devices?
tried:        Built the app from 1c993e3 for the Android emulator and the iPhone 17 Pro and
              cleared the old frontier app's data. On each: ran the ceremony, granted two
              members, revoked one, wrote three encrypted contents with a key update between
              the last two, closed and reopened the app, and recovered from the cold key.
result:       Held on both:
              - The identity and the group reload after a full close, with the same members
                at the same levels.
              - All three encrypted contents read after a restart, with nothing pending.
              - Recovery adds the new device and carries the group over.
              Broke: nothing.
              Not run: opening an earlier build's data on a device. F-4 covers that in the
              core.
              Evidence: evidence/F-5/devices.txt.
gap:          none
outcome:      promote — closes F-4's open question, so Keyhive 0.13.0 is a candidate for
              main. main should wait until the app has a way to move a person to a new
              identity, because stored Keyhive data doesn't carry over (G-4)
checks:       gitleaks clean · cargo audit: as in F-4, no package changed ·
              cold_keys_are_exported_and_never_persisted pass (F-4, same code); extended no ·
              keyhive version recorded yes (0.13.0; no local patch) · app IDs unchanged yes
```

```
exp:          F-6 — one encrypted document synced between two instances of the core
date:         2026-12-31
base:         frontier@4338cf0 · keyhive 0.13.0 (from crates.io; no local patch) · subduction
              1fe0c60 (no local patch)
question:     Can two instances of the core sync one Keyhive-encrypted Automerge document
              through a local Subduction relay?
tried:        1. Joined the three in one new file, f6_sync.rs, behind the subduction feature:
                 one Automerge change is one Keyhive ciphertext is one Subduction commit.
                 Subduction carries the ciphertext and Keyhive's events but leaves the
                 encrypting and decrypting to the app.
              2. Ran Subduction's own subduction_cli server on 127.0.0.1 as the relay, and
                 synced the app's threads document through it: two instances in one process,
                 then in two processes. Each instance keeps the thread in its own database.
              3. Tried to get in as an outsider, a relay-level member and a reader.
result:       Held:
              - Both instances end with the same document: a member added after the first
                message, a key update, concurrent writes and a disconnect included.
              - The relay's files hold every ciphertext and no message text. It refuses an
                outsider, and a relay-level member can't decrypt.
              - lfs_core: 50 pass, 0 fail, 12 ignored without the feature, as before.
              Broke, or needs the app:
              - A reader's change is encrypted, relayed and delivered. Subduction leaves
                judging the author to the reader, so f6_sync does it, by current access
                only. That isn't enough once a writer has been removed.
              - The app names a change by 32 bare bytes, Subduction's ChangeId adds a length.
                A revocation that records content heads under the first isn't applied by a
                Keyhive using the second. f6_sync uses ChangeId; groups.rs doesn't yet.
              - Two instances that each open a new threads document and then join them show
                one side's messages only.
              Not run: Android and iOS builds, either device, a restart, revoking during
              sync, fragments. Keyhive's and Subduction's state is in memory only.
              Evidence: evidence/F-6/.
gap:          none
outcome:      park — holds in the core on one machine; needs both devices next
checks:       gitleaks clean · cargo audit: 0 vulnerabilities, the same 5 allowed warnings;
              5 packages added, all behind the feature ·
              cold_keys_are_exported_and_never_persisted pass; extended no, nothing new is
              stored · keyhive version recorded yes (0.13.0; no local patch) · app IDs
              unchanged yes
```

```
exp:          F-7 — one encrypted thread between two devices: what the app needs first
date:         2026-12-31
base:         frontier@2869748 · keyhive 0.13.0 (from crates.io; no local patch) · subduction
              1fe0c60 (no local patch)
question:     Can the app keep its sync state across restarts without storing a secret, and
              sync a thread that only one device may start?
tried:        1. Named changes the way Subduction does (ChangeId) everywhere the app uses
                 Keyhive. The label is part of the ciphertext, so F-1 content rows got a new
                 tag, .kh.v2.
              2. Added f7_device.rs: a test identity of its own, and one step per tap (set
                 up, start, show code, add, join, write, sync). Keyhive's events, the
                 encrypted changes and the thread are stored in four rows, written together.
                 As in F-1, a step returns the secrets, the shell saves them, and only then
                 are the rows written.
              3. A device starts a thread or joins one, never both. One that joined can't
                 write until the starter's first change has arrived.
              4. Added a sync test screen to both shells, debug builds only, and
                 LFS_FEATURES=subduction to the device build tasks. Sync stays out otherwise.
              5. Ran two databases as two phones against Subduction's own relay.
result:       Held:
              - Both ended with the same five messages in the same order, through relaunches
                before and after syncs, writes on both sides while the relay was down, a
                relay restart, and a sync whose result was never saved.
              - Neither database holds a seed or a prekey secret, and the relay's files hold no
                message text.
              - Identities and groups stored by the previous build still load, and its groups
                keep their members and levels.
              - The generated bindings are identical with and without the feature.
              Broke, or to know:
              - F-1 content stored by an earlier build is refused, so the F-1 section needs
                Set up again. The identity and groups don't.
              - Keyhive makes new prekeys each time it is rebuilt, and the next sync
                publishes them. A device that didn't save them after a relaunch couldn't
                open what was later encrypted to them, so a relaunch saves secrets too. The
                export grows by nine key pairs each time, and every step rewrites all four
                rows. Fine for a test, not for real use.
              Not run: the two devices. Not tried: removing a device; a new device loading a
              thread after a writer was removed, where the check of authors by current access
              would drop that writer's old messages.
              Evidence: evidence/F-7/.
gap:          none
outcome:      park — holds in the core, and both apps build; needs the run on both devices
checks:       gitleaks clean · cargo audit: 0 vulnerabilities, the same 5 allowed warnings;
              no package changed · cold_keys_are_exported_and_never_persisted pass; extended
              yes, it now also covers the sync rows · keyhive version recorded yes (0.13.0;
              no local patch) · app IDs unchanged yes
```

```
exp:          F-8 — removing a device from an encrypted thread
date:         2026-12-31
base:         frontier, on F-7 · keyhive 0.13.0 (from crates.io; no local patch) · subduction
              1fe0c60 (no local patch)
question:     Once a device is removed from a thread, can it read anything written after that?
tried:        1. Added removal to f6_sync.rs. It records the thread's heads in the revocation and
                 also ends the access of anyone the removed device had let in. It is in the
                 core and its tests only; no screen offers it.
              2. Ran two to four databases as phones against Subduction's own relay
                 (f8_tests.rs): an ordinary removal, a relay restart after it, members who are
                 offline or haven't heard, a device added later, and the device added back.
              3. Played the attacker: gave the removed device's saved keys every ciphertext and
                 key event the others held, in five mixes and in its running state, past the
                 relay and the app's checks. The same search by a member opens everything.
result:       Held:
              - Nothing written after the removal opens: not the remover's messages, sent or
                not, nor those of members who have heard of it, also when the removed device
                and a member had each just changed their keys.
              - The relay gives the removed device nothing new and takes nothing from it, also
                after a relay restart. The app says it was removed, and it keeps what it had.
              - A device it had let in on its own is out too.
              To know:
              - Removal counts from when each writer hears of it. A member who hasn't synced
                since still writes so that the removed device can read, and until the remover
                syncs, the relay still delivers it.
              - Added back, a device also reads what was written while it was out.
              Broke, fixed here:
              - The F-7 check of authors, by who may write today, dropped a removed member's
                earlier messages on any device that hadn't loaded them yet, and everything
                written after them could not be applied. A change now also counts if someone
                who may write built on it, or if it was in the thread when its author was
                removed. That record is believed only from someone who administers the thread;
                the removed device can sign one too, and a test shows it is ignored.
              - A late message from a removed device that nobody answered shows only on
                devices that took it before they heard. Once one of them writes, it shows on
                all. Not changed.
              Not run: any device. Not tried: removing the device that started the thread, or
              a relay that misbehaves.
              Evidence: evidence/F-8/.
gap:          none
outcome:      park — holds in the core; needs a screen and the run on both devices
checks:       gitleaks clean · cargo audit: 0 vulnerabilities, the same 5 allowed warnings;
              no package changed · cold_keys_are_exported_and_never_persisted pass; extended
              no, nothing new is stored · keyhive version recorded yes (0.13.0; no local
              patch) · app IDs unchanged yes
```

```
exp:          F-9 — one encrypted thread synced between an iPhone and Android
date:         2027-01-01 (started 2026-12-31)
base:         frontier@43d93e2 · keyhive 0.13.0 (from crates.io; no local patch) · subduction
              1fe0c60 (no local patch)
question:     Does what F-7 found in the core hold in the app on both devices?
tried:        Built the app from 43d93e2 with the subduction feature for the iPhone 17 Pro and
              the Android emulator, and ran Subduction's own relay on the Mac. The iPhone
              reached it over Wi-Fi, the emulator through adb reverse. The iPhone started a
              thread and added the emulator, which joined with the thread's code. Each wrote
              a message and synced. Then the relay was stopped, each wrote one more, both apps
              were closed and opened again, the relay was restarted, and both synced.
result:       Held on both:
              - Both ended with the same four messages in the same order, at the same document
                heads, with nothing sealed, refused or pending.
              - Each kept its thread and its own offline message through a full close, and the
                relay carried on after a restart with its key and data.
              - With the relay off, a message is still written and saved. The emulator's log
                shows the sync failing with "couldn't reach the relay".
              - The relay's files and log hold none of the four messages as text.
              - A sync took 0.9 to 1.5 seconds.
              To know:
              - The first Start thread on the iPhone didn't take and the second did. Probably
                iOS was still asking for local network access; the cause wasn't confirmed.
              - The stored key pairs grew by nine at every launch, as F-7 said they would.
              Not run: a physical Android device; the iPhone's offline error wasn't captured.
              Not tried: removing a device (F-8, core only), a relay beyond this Mac, or
              syncing without a tap.
              Evidence: evidence/F-9/devices.txt.
gap:          none
outcome:      promote — closes F-7's open question, so encrypted sync is a candidate for main.
              main should wait for Keyhive 0.13.0 (F-5), a way to remove a device in the app
              (F-8), and key storage that doesn't grow at every launch
checks:       gitleaks clean · cargo audit: as in F-8, no package changed ·
              cold_keys_are_exported_and_never_persisted pass (F-8, same code); extended no ·
              keyhive version recorded yes (0.13.0; no local patch) · app IDs unchanged yes
```

```
exp:          F-10 — a Remove button, and removing a device on two devices
date:         2027-01-01
base:         frontier@d2651e0 · keyhive 0.13.0 (from crates.io; no local patch) · subduction
              1fe0c60 (no local patch)
question:     Does the removal F-8 found in the core hold in the app on both devices?
tried:        1. Added a removal step to the device surface (f7_device.rs). The device that
                 started the thread lists everyone else who may write, each by the first 13
                 digits of its id, and the sync test screen shows a Remove button for each. A
                 second tap confirms. F-8's six tests now remove through that step.
              2. Ran the iPhone 17 Pro and the Android emulator on the thread from F-9, with
                 Subduction's own relay on the Mac. The iPhone wrote a message and both
                 synced. The iPhone removed the emulator, wrote another message and synced.
                 The emulator synced, tried to write, was closed and opened, and synced again.
              3. Added the emulator back with a new code, and synced both.
result:       Held:
              - The removed emulator did not get the message written after its removal, before
                or after a restart. It said it was removed, kept the five messages it had, and
                could not write.
              - Added back, it got the missing message, so the removal was what had kept it
                out. Both then showed the same six messages at the same document heads.
              - The iPhone offered the button again. The emulator, which joined, offered none.
              - The relay's files and log hold none of the new messages as text.
              To know:
              - Only the device that started a thread can remove others, and it can't be
                removed.
              - F-8's limits stand: what a device has received stays on it, members who
                haven't synced since still write so that it can read, and a device added back
                reads what it missed.
              Not run: a physical Android device; a third device, except in the core tests.
              The iPhone's screen right after the removal wasn't captured.
              Evidence: evidence/F-10/devices.txt.
gap:          none
outcome:      promote — closes what F-8 was parked for, so removal is a candidate for main
              together with encrypted sync (F-9). main should still wait for Keyhive 0.13.0
              (F-5) and key storage that doesn't grow at every launch
checks:       gitleaks clean · cargo audit: no findings beyond the 5 allowed warnings; no
              package changed · cold_keys_are_exported_and_never_persisted pass; extended no,
              nothing new is stored · keyhive version recorded yes (0.13.0; no local patch) ·
              app IDs unchanged yes
```

```
exp:          F-11 — saved keys that don't grow at every launch
date:         2027-01-01
base:         frontier@b0e1587 · keyhive 0.13.0 (from crates.io; no local patch) · subduction
              1fe0c60 (no local patch)
question:     Can a device be rebuilt at launch without making new keys, and lose nothing?
tried:        1. Found the cause. Keyhive::generate always makes a new set of prekeys, and the
                 app left the device's own prekey events out of what it stored. So each launch
                 added nine key pairs to the saved secrets, and nine events to what every
                 other device holds.
              2. The device's own prekey events, which are public, now stay in the f7:keys
                 row. At launch they and the saved secrets make a Keyhive archive in memory,
                 and Keyhive is rebuilt from that (hive_for in f6_sync.rs). The store still
                 holds no secret.
              3. Four new core tests: launches after every step of a thread, with and without
                 a relay, and rows as the earlier build saved them.
              4. Ran the iPhone 17 Pro and the Android emulator on the thread from F-9 and
                 F-10. Both were closed and opened several times, each wrote a message and
                 synced, and both were closed and opened twice more.
result:       Held:
              - A launch adds nothing. In the core the saved secrets and the stored key events
                are byte for byte the same afterward. Before the change, four launches took
                9 key pairs to 45.
              - On the devices the first launch made one last set of nine, as rows from F-7 to
                F-10 need: 55 to 64 on the iPhone, 50 to 59 on the emulator. Later launches
                left both counts as they were.
              - Both ended with the same eight messages in the same order, at the same document
                heads. Each write added one key pair, and two more launches added none.
              - In the core, a device code shown before several launches still works, messages
                from before and after open, and removing a device and adding it back work.
              - The relay's files and log hold no text of the new messages.
              To know:
              - Keys still grow with use: two pairs for each device code shown, and one when a
                device changes the thread's key. Old ones are kept, because stored messages are
                opened with them again at each launch. Pairs collected before this stay too.
              - At the first sync after the update the relay gives back older prekey events
                the devices hadn't kept. The emulator went from 94 to 152, once.
              - The archive is put together from Keyhive's documented byte layout, because
                0.13.0 has no constructor for one. Moving to another Keyhive version means
                checking this again.
              - Reloading the thread took about 24 ms in an optimized build on the build
                machine, up from 14, with 91 key events held.
              - The F-1 section still makes new pairs each time it is rebuilt. It is a probe
                and wasn't changed.
              - f6_two_instances_sync_one_encrypted_document sometimes misses an update it
                didn't ask for when many tests run at once: 3 of 24 runs before this change,
                2 of 24 with it. It passes on its own.
              Not run: a physical Android device.
              Evidence: evidence/F-11/keys.txt.
gap:          none
outcome:      promote — closes the last thing F-9 and F-10 named besides Keyhive, so main waits
              for Keyhive 0.13.0 (F-5)
checks:       gitleaks clean · cargo audit: no findings beyond the 5 allowed warnings; no
              package changed · cold_keys_are_exported_and_never_persisted pass; extended no,
              the device's own public prekey events are new in an existing row · keyhive
              version recorded yes (0.13.0; no local patch) · app IDs unchanged yes
```

```
exp:          F-12 — a second test app that opens a moved copy
date:         2027-01-01
base:         frontier@aa946bf · keyhive 0.13.0 (from crates.io; no local patch) · subduction
              1fe0c60 (no local patch)
question:     Can an app beside the original open data moved from Keyhive 0.5 to 0.13, and
              leave the original as it is?
tried:        1. Added an Android build type, moved: this branch's debug build with the app ID
                 social.localfirst.shell.frontier.moved, its own name, a notice at the top, and
                 backup turned off. `./gradlew assembleMoved` builds it.
              2. Installed it on the Pixel_9 emulator beside the original app and this
                 branch's app, and put in a copy of the file the mover made (G-4).
              3. Recovered the identity in it with a backup key, then closed and opened it
                 twice.
              4. Did the same with made-up files on a second emulator, one of them with
                 documents, and tried a wrong key.
result:       Held:
              - The identity and the group recovered, and the device got a key of its own. Both
                were there after each restart.
              - The databases and install times of the other two apps did not change.
              - With made-up data, the profile, pings and threads were byte for byte the same
                after Recover and two restarts.
              - A wrong key was refused, and the stored file did not change.
              To know:
              - The emulator's copy held no documents, so documents have only been opened from
                made-up data.
              - The group's earlier members were stand-ins without keys, so the group has one
                member, the device.
              - The sync test section has its own test identity. It isn't connected to the moved
                one.
              - The recovery key field now hides what is typed, in every build.
              - The mover's code is not on this branch.
              Not run: the iPhone; a physical Android device.
              Evidence: evidence/F-12/moved-copy.txt.
gap:          G-4
outcome:      park — the app stays on this branch, for testing only. main moves once, when
              Keyhive's new keys are out (G-4)
checks:       gitleaks clean · cargo audit: no findings beyond the 5 allowed warnings; no
              package changed · cold_keys_are_exported_and_never_persisted pass; extended no,
              nothing new is stored by the core · keyhive version recorded yes (0.13.0; no
              local patch) · app IDs: the two earlier ones unchanged, one added (rule 4)
```

```
exp:          F-13 — the moved copy on an iPhone
date:         2027-01-01
base:         frontier@a5ea728 · keyhive 0.13.0 (from crates.io; no local patch) · subduction
              1fe0c60 (no local patch)
question:     Can the iPhone's own data be copied off, moved from Keyhive 0.5 to 0.13 and
              opened in an app beside the original, leaving the original as it is?
tried:        1. Copied the original app's database from the iPhone 17 Pro to the Mac with
                 Apple's devicectl, which only read it. Two copies in a row matched.
              2. Moved that copy with the mover (G-4).
              3. Added Moved.xcconfig: this branch's debug build with the app ID
                 com.uxminds.lfs.LfsShell.frontier.moved, its own name and Keychain service, and
                 a notice at the top. The project file didn't change.
              4. Installed it beside the original app and this branch's app. The Mac put the
                 moved file in the new app's Documents folder, and the app took it from there
                 at its first launch.
              5. Recovered the identity with a backup key, then closed and opened the app twice.
result:       Held:
              - The identity and the group recovered, and the iPhone got a key of its own. Both
                were there after each restart.
              - The databases of the other two apps did not change.
              To know:
              - The iPhone's copy held no documents either, so documents have still only been
                opened from made-up data.
              - The group's earlier members were stand-ins without keys, so the group has one
                member, the device.
              - Without a moved file the app stops before opening anything, so it can't start an
                empty database by mistake.
              - The app keeps its copy out of iCloud and computer backups.
              - The recovery key field now hides what is typed, in every iOS build.
              - The sync test section has its own test identity. It isn't connected to the moved
                one.
              Not run: a physical Android device.
              Evidence: evidence/F-13/moved-copy-iphone.txt.
gap:          G-4
outcome:      park — the app stays on this branch, for testing only. main moves once, when
              Keyhive's new keys are out (G-4)
checks:       gitleaks clean · cargo audit: no findings beyond the 5 allowed warnings; no
              package changed · cold_keys_are_exported_and_never_persisted pass; extended no,
              nothing new is stored by the core · keyhive version recorded yes (0.13.0; no
              local patch) · app IDs: the earlier ones unchanged, one added (rule 4)
```

```
exp:          F-14 — encrypted sync on the person's own identity (core only)
date:         2027-01-01
base:         frontier@cb989df · keyhive 0.13.0 (from crates.io; no local patch) · subduction
              1fe0c60 (no local patch)
question:     Can threads sync, and phones be added and removed, under the identity the app
              sets up or recovers, instead of a separate test identity (F-7, F-8)?
tried:        1. Wrote identity_sync.rs: start a thread, link a phone, invite or remove a
                 person, remove a phone, write, sync. A screen can call it; none does yet.
              2. Made people the members. A phone belongs to its identity and to nothing else,
                 so adding or removing one happens once and holds for every thread.
              3. A one-time key starts each thread and group in the identity's name and is
                 dropped. Recover adds a phone to the identity only.
              4. New rules: a phone adds people at its own level or below, and removes those it
                 added. Removing anyone else, or a phone, takes a backup key.
              5. Gave each thread a document of its own and copied its messages in. The stored
                 threads document isn't changed.
              6. Tested with made-up people, each phone a separate database, and Subduction's
                 own relay between them.
result:       Held:
              - New threads opened on the other phone 40 of 40 times, before and after a
                restart, for a phone that was set up, one that was recovered and one that was
                linked.
              - A linked phone got every thread. A friend invited by one phone was in for both.
              - A phone removed with a backup key was told so, got nothing new from the relay,
                and could not write. Its keys opened nothing new when a test handed it
                everything the others held.
              - A phone linked after that removal read the whole thread.
              - The file a friend or a second phone holds names no other group. A thread's
                document names no other thread.
              - No backup key and no phone's secret is in the stored file.
              Broke, and fixed:
              - Setup and Recover publish a phone key and drop its secret half, so a second
                phone opened 0 of 40 new threads. The first time sync opens, the phone now
                replaces such a key.
              - Keyhive's export leaves out the keys and certificates of people who were
                removed, and the thread's key changes can't be replayed without them. The phone
                now keeps every public event it has held.
              - The relay refused a linked phone until it had seen the threads' certificates,
                so the code for a new phone carries them.
              To know:
              - After a phone is linked, another phone must sync twice before the new one can
                read. The sync says so.
              - Removing a phone also removes the people it had invited. The app lists them, to
                be invited again.
              - A linked phone could add another phone to the identity without a backup key.
                The app asks for one; Keyhive doesn't.
              - A person's code is about 4,900 characters, so it needs a file or several QR
                codes.
              - This changes groups set up on this branch from now on. Test data from before
                keeps its old members, so a test app should start again from a fresh copy.
              Not run: any screen or device; moved data; a crash between two saves; a phone
              recovered in place reading its older threads.
              Evidence: evidence/F-14/identity-sync.txt.
gap:          G-4
outcome:      park — the core stays on this branch. Screens and device runs wait for a Keyhive
              release with the new keys (G-4)
checks:       gitleaks clean · cargo audit: no findings beyond the 5 allowed warnings; no
              package changed · cold_keys_are_exported_and_never_persisted pass; extended yes,
              for the new rows and a linked phone · keyhive version recorded yes (0.13.0; no
              local patch) · app IDs unchanged yes
```
