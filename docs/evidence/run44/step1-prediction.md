# Step 1 prediction (written before any change)

Start: main at 665674c. core/Cargo.lock sha256 prefix 028861781f14907d.

Change: `git apply` of a prepared lockfile patch (sha256 prefix 389553c8). `cargo update` is not used, because on 2026-12-31 it resolves to newer releases than the ones tested.

## Tracked files

Only core/Cargo.lock changes. No manifest changes. Any other tracked change is a mismatch.

## core/Cargo.lock

- 24 hunks, 49 lines added, 49 removed. Each one is listed in step1-hunks-predicted.txt, with checksums cut to 16 characters.
- sha256 prefix after: 89b849c61c71426e.
- 571 packages before and after. None added or removed by name.
- Keyhive stays at 90fe4a51 (8 references) and Subduction at 21b2e6b8 (5 references).

Versions: ctutils 0.4.2 -> 0.4.9; curve25519-dalek 4.1.3 -> 4.1.4 and 5.0.0 -> 5.1.1; form_urlencoded 1.2.2 -> 1.2.3; libc 0.2.189 -> 0.2.192; pin-project-lite 0.2.17 -> 0.2.19; quinn-proto 0.11.18 -> 0.11.19; quinn-udp 0.5.15 -> 0.5.16; rustix 1.1.5 -> 1.1.7; rustls-webpki 0.103.15 -> 0.103.17; serde, serde_core and serde_derive 1.0.229 -> 1.0.230; serde_json 1.0.151 -> 1.0.158; tokio 1.53.1 -> 1.54.2; url 2.5.8 -> 2.5.9; webpki-root-certs 1.0.9 -> 1.0.12; webpki-roots 1.0.9 -> 1.0.12; yoke-derive 0.8.3 -> 0.8.4.

Re-linked: four curve25519-dalek users follow the new versions; windows-sys 0.61.2 -> 0.52.0 in errno, quinn-udp, rustix, rustls-platform-verifier, tempfile and winapi-util (Windows only); getrandom 0.4.3 -> 0.3.4 in tempfile.

## Trusted roots

121 -> 112. Nine removed, none added. Listed in step1-roots-removed.txt.

## Checks after the change

- `cargo make test`: 50 passed, 0 failed, 2 ignored.
- `cargo make test-network`: resolve_known_did_to_pds passes.
- `cargo audit`: two entries left, RUSTSEC-2026-0387 (crypto-bigint) and RUSTSEC-2026-0459 (libsqlite3-sys), and 6 allowed warnings: basic-toml, bincode, chrono, derivative, lru, paste. Any other entry stops the run.
- Android and iOS libraries: none of the nine removed root names, and Amazon Root CA 1 and ISRG Root X1 present.
- Generated bindings: identical to the ones generated before the change.
- Android emulator: version 5, ADMIN, 6 members load after installing over the old build. iPhone: version 4, admin, 5 members. One Grant Read raises each version by one and survives a relaunch. Resolve returns `resolvePds ok` on both.
