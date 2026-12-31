# Step 5: device checks

Both devices were updated in place over the Run 44 build, with the stored data kept. Both already held an identity and a group. Versions, levels and members were read from the screens. Screenshots in this folder cover, for each device, the state before any tap, the state after the grant, a passing resolve and the state after the relaunch, plus the first failed resolve on Android. The second and third Android resolves were read from screenshots not committed here. The crash log result was read from the terminal. The iPhone's state before the update was not read again in this run; it is the end state recorded in Run 44.

| Check | Android emulator-5554 | iPhone 17 Pro |
|---|---|---|
| Left by the Run 44 build | version 6, ADMIN, 7 members | version 5, admin, 6 members |
| New build, before any tap | same version, level and 7 members | same version, level and 6 members |
| One Grant Read | version 7, 8 members | version 6, 7 members |
| After force quit and relaunch | version 7, ADMIN, same 8 members | version 6, admin, same 7 members |
| Live resolve | failed twice, then ok in 1388 ms; ok in 1319 ms after the relaunch. See below | ok in 167 ms on the first try, Wi-Fi on |
| Stored rows | identical before and after the new build opened the database; integrity check ok (step5-android-installed.txt) | not checked; iOS does not allow copying the database out as easily |
| Bundled SQLite | 3.54.1 present and 3.53.2 absent in the library read back from the installed app | the same, in the build product that was installed (iOS does not allow reading it back) |
| Crash log | empty | not read |

Every resolve that passed returned https://puffball.us-east.host.bsky.network, the same address as Run 44.

## The Android resolves that failed

In the order they happened, 2026-12-31. The app was left open for tries 1 to 3, with nothing reinstalled or restarted between them.

1. About 19:10Z (14:10 EST): `CoreException after 898 ms: v1=http client error: error sending request for url (https://plc.directory/...)`. The message gives no cause. The run was held.
2. 19:11:39Z: the Mac fetched the same address (200). The emulator resolved the name. Its two pings to plc.directory had no reply, which may only mean the server ignores pings; its pings to 8.8.8.8 had replies, with damaged data and impossible times.
3. About 19:15Z (14:15 EST), a new tap: the same error after 33 ms.
4. 19:16:35Z: the emulator could open a connection to plc.directory on port 443, both from the shell and with the app's own user ID. The line "unknown host" in that output is from a separate IPv6 ping (`ping6`) to the same name. This checked the connection only, not HTTPS.
5. 19:17:29Z: the live network test at this lockfile passed five times out of five on the Mac. The server's certificate chain leads to Amazon Root CA 1.
6. About 19:18Z (14:18 EST), a new tap: ok in 1388 ms.
7. About 19:21Z (14:21 EST), a new tap after the relaunch: ok in 1319 ms.

The terminal output for items 2, 4 and 5 is in step5-android-resolve-diagnosis.txt.

Reading: the change is not a plausible cause (Inferred). The same installed app, still running, went from failing to passing, and a fault in the certificate list or the TLS setup would be expected to fail every time. For arm64 Android, the versions and features of the HTTP, TLS and trusted-root packages are the same before and after the change; four helper packages below them (futures-io, subtle, tokio-util, zeroize) keep their versions and lose optional features that only the removed libraries needed. The Run 44 app was not tried on the emulator during the failures, so there is no side-by-side result. The cause of the two failures was not found.

## Taps outside the plan

- Android: Run ceremony was also tapped, around the time of the grant. The app answered `IdentityAlreadyEnrolled`. The code refuses at that point before it creates or writes anything (core/crates/lfs_core/src/ceremony.rs), and the app stores a device key only after the ceremony succeeds (MainActivity.kt, runCeremony). The identity and all members loaded after the relaunch. The stored rows were not compared after this tap.
- Android: a word was typed into the note box by accident and not saved. The app showed the stored note at 0 characters after the relaunch.
