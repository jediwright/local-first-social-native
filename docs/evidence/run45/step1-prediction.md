# Step 1 prediction (written before any change)

Start: main at d664e95. core/Cargo.lock sha256 prefix 89b849c61c71426e, the Run 44 lockfile.

Change: `git apply` of a prepared patch (sha256 prefix b42534d4). Regenerating the lockfile from the new manifest with cargo gave the same file on 2026-12-31.

## Tracked files

Two: core/crates/lfs_core/Cargo.toml (1 line added, 4 removed) and core/Cargo.lock (13 added, 304 removed). Any other tracked change is a mismatch.

## Manifest

- Remove atrium-oauth, atrium-repo and atrium-crypto. No source file imports them. They can be added back when sign-in work needs them.
- rusqlite 0.40 -> 0.41, the smallest step that includes the libsqlite3-sys fix.

## core/Cargo.lock

- 35 hunks, listed in step1-hunks-predicted.txt with checksums cut to 16 characters.
- sha256 prefix after: e92bbd41a38f735e.
- 571 packages before, 549 after: 22 removed, none added.
- rusqlite 0.40.2 -> 0.41.1 and libsqlite3-sys 0.38.2 -> 0.39.1. Bundled SQLite 3.53.2 -> 3.54.1.
- Keyhive stays at 90fe4a51 (8 references) and Subduction at 21b2e6b8 (5 references).

## Checks after the change

- `cargo make test`: 50 passed, 0 failed, 2 ignored.
- `cargo make test-network`: resolve_known_did_to_pds passes.
- `cargo audit`: no vulnerabilities, and 6 allowed warnings: basic-toml, bincode, chrono, derivative, lru, paste. Any other entry stops the run.
- Built Android and iOS libraries carry SQLite 3.54.1 and not 3.53.2, and none of the nine roots removed in Run 44.
- Generated bindings: identical to the ones from Run 44.
- Each device opens the database left by the Run 44 build. Android emulator: version 6, ADMIN, 7 members. iPhone: version 5, admin, 6 members. One Grant Read raises version and members by one and survives a relaunch. Resolve returns `resolvePds ok` on both.
