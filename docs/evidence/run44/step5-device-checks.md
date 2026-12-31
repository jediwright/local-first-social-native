# Step 5: device checks

Both devices were updated in place, over the build of 2026-10-15, with the stored data kept. Both already held an identity recovered in Run 40. The Android build date was read from the device; the iPhone's is inferred from Run 42, because the installed build was not checked. Screenshots in this folder cover the Android relaunch, the Android resolve and the three iPhone resolves. The states before the update, before any tap and after the grant were read from screenshots not committed here. The iPhone member count after the relaunch, the Safari result and the frontier app's failure were read on the phone and reported by hand. The crash log result was read from the terminal.

| Check | Android emulator-5554 | iPhone 17 Pro |
|---|---|---|
| Before the update | version 5, ADMIN, 6 members | version 4, admin, 5 members |
| New build, before any tap | same version, level and 6 members | same version, level and 5 members |
| One Grant Read | version 6, 7 members | version 5, 6 members |
| After force quit and relaunch | version 6, 7 members | version 5, 6 members |
| Live resolve | ok in 1214 ms | ok in 210 ms, on mobile data, and in 220 ms on Wi-Fi. Failed first on Wi-Fi, see below |
| Trusted roots | nine removed names absent in the library read back from the installed app | nine removed names absent in the build product that was installed (iOS does not allow reading it back) |
| Crash log | empty. One screen capture had shown the home screen instead of the app; the resolve was repeated and passed | not read |

Both resolves returned https://puffball.us-east.host.bsky.network, the same address as Run 42.

## webpki-roots version in the installed builds

The library does not carry the webpki-roots version string, so the version is read from the contents. All nine names are in 1.0.9; six of them are still in 1.0.11; none are in 1.0.12. The old Android app, checked the same way before the update, contained all nine. The lockfile and `cargo tree` give 1.0.12 for every target.

## The iPhone resolve that failed on Wi-Fi

In the order it happened, 2026-12-31, about 18:23Z to 18:30Z (13:23 to 13:30 EST):

1. New build, Wi-Fi: `resolvePds error: Network("http client error: error sending request for url (https://plc.directory/...)")`. The message gives no cause. The run was held.
2. Safari on the same phone and Wi-Fi opened the same address.
3. New build, Wi-Fi, 18:26Z: still showing the error. Not recorded whether this was a new attempt or the earlier message.
4. The frontier branch's app, whose lockfile still has webpki-roots 1.0.9, failed on the same phone and Wi-Fi.
5. New build, Wi-Fi off, mobile data: ok in 210 ms.
6. New build, Wi-Fi turned back on: ok in 220 ms.

Reading: the update is not the cause. The app with the old root list failed the same way, and the new build passed on mobile data and then on the same Wi-Fi after it reconnected (Inferred). The cause of the first failures was not found. Name lookups for the same host had also failed on the Mac at 17:47Z, before the lockfile was changed.
