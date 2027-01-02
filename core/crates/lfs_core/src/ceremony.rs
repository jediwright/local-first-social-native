//! Identity ceremony — Run 37, Phase 1 Build Plan v0.1.1 §9 row 3.
//!
//! Creates the participant's `identity` document on the pinned `keyhive_core`
//! (`90fe4a51`, H6) and is the FIRST caller of the consumer-policy delegation
//! floor (`policy::check_delegation_floor`). Everything that names Keyhive
//! outside the storage adapter and the policy module lives in this one file,
//! so H1's grep names exactly three modules from Run 37 on: `storage`
//! (owns the persisted bytes), `policy` (owns the rules), `ceremony` (owns
//! the one ceremony that produces the bytes the rules govern).
//!
//! What the ceremony does (spec v0.1.4 §3.2, §5.2; memo v0.1.2 §6; plan §4
//! H2/H3/H5):
//!
//! 1. Generates two cold admin signing keys in memory — the PRIMARY admin key
//!    and the RECOVERY key (spec §5.2: the recovery key is itself an admin
//!    delegation, not a data-recovery secret).
//! 2. Creates the `identity` document with `keyhive_core`'s own ceremony:
//!    `Document::generate` runs `EphemeralSigner::with_signer`, so the root
//!    signing key is destroyed at creation (spec §3.2: "the root cannot be
//!    lost or stolen as a key; only delegations can be"); every parent named
//!    at generation receives an `Admin` delegation from that ephemeral root
//!    (source read at the pin: `principal/group.rs`, `generate_after_content`).
//!    The primary key is the document's active parent and the recovery key its
//!    co-parent → exactly two admin delegations.
//! 3. Counts the Admin delegations the document actually holds and passes the
//!    count through `policy::check_delegation_floor` — the floor is enforced
//!    by THIS app's policy, not by core (H2). A refusal maps onto
//!    `CoreError::Policy` (ruled Run 37, floor only; the grant bar is Run 38).
//! 4. Persists the document's delegations — signed `KH` frames,
//!    the public proof bytes and nothing else — through the storage adapter
//!    under the new format tag `storage::FORMAT_KEYHIVE_STATIC_DELEGATIONS_V1`
//!    (the first Keyhive bytes in SQLite). The encoding is Keyhive's
//!    own canonical one; the tag is the seam that absorbs a change there
//!    (rows are never re-tagged — Run 30 rule). The full `Archive` was considered
//!    and NOT chosen: it carries the active agent's prekey SECRETS, and the
//!    active agent here is the cold primary admin.
//! 5. Returns the cold material to the caller as `ColdKeyExport` — produced,
//!    exported, never written by the core (plan §9 row 3 "cold key
//!    off-device"). Custody past the FFI boundary is the shell's.
//!
//! Rooting level (H5, memo §6, spec L-12): the level arrives from
//! configuration (`IdentityConfig`) and is RECORDED, together with
//! `policy::delegation_floor_status(level)`, in the returned record. It is
//! not enacted: `keyhive_core` 0.13 has Keyline, but its
//! `generate_doc` always roots parents at `Admin` and takes no level. Under `Admin` rooting the record
//! carries `FloorStatus::WithdrawnPendingL12`, i.e. spec L-12's caveat: the
//! floor is withdrawn under Admin-rooting unless the recovery delegation is a
//! FROST 2-of-3 share (not modelled in Phase 1).
//!
//! H3: the Keyhive document ID never crosses FFI and appears in no log
//! path; the record carries the storage row id.
//!
//! Run 38 (plan v0.1.1 §9 row 4; D-38 record `1a354226…` §2, rulings
//! CARRIED; amendment pack `473ed745…` §0 OR-1/OR-4):
//!
//! 6. D-38-3 / OR-1 — a THIRD delegation on the identity document: the DEVICE
//!    key at `Edit`, issued by the primary admin (the active agent) with
//!    `add_member` after `generate_doc` and before the heads are collected.
//!    The device's `Individual` is introduced by contact card exactly as the
//!    recovery key is. `admin_delegations` still counts `can == Admin` only,
//!    so the floor count stays at two; the persisted identity row now holds
//!    three delegations under the SAME v1 tag (same serde type; `can` is a
//!    field). Device-seed source ruled A1 in-run: the ceremony generates the
//!    device `MemorySigner` and its seed crosses FFI once as
//!    `DeviceKeyExport` beside the cold keys; the seed never lands in SQLite.
//! 7. D-38-4 / OR-4 — the admin `KeyOp`s (the primary and recovery contact
//!    cards) plus the device's own are persisted as a second row under a NEW
//!    tag, `storage::FORMAT_KEYHIVE_STATIC_EVENTS_V1`, as
//!    `Vec<Event>` (`PrekeysExpanded` variants) — the type
//!    `ingest_unsorted_static_events` consumes, not the v1 delegation type.
//!    Without them a device-active hive cannot resolve the two cold admin
//!    delegates (`UnknownAgent`); with them the identity document reloads
//!    from the two rows into a hive whose active agent is the device
//!    (`reload_with`), which is the path Run 40's recovery re-uses with a
//!    re-imported admin as active agent. The test
//!    `identity_row_reloads_into_device_hive` decides whether the reload
//!    lifts here (green) or at Run 39 (red) — OR-4.

use crate::policy::{self, FloorStatus};
use crate::storage::{self, DocStore};
use crate::{CoreError, IdentityConfig, RootingLevel};
use crate::hive::{self, id_of, new_hive, rng, Event, Hive};
use keyline::power::Power as Access;
use keyhive_crypto::signer::memory::MemorySigner;
use keyhive_crypto::verifiable::Verifiable;
use nonempty::nonempty;
// Run 38 — same crate, same rev (D-38-4 "not a new dependency"): the event
// and id types the reload path ingests and resolves.
use keyhive_core::contact_card::ContactCard;
use keyhive_core::event::static_event::StaticEvent;
use keyhive_core::principal::document::id::DocumentId;
use keyhive_crypto::identifier::Identifier;
use keyhive_core::principal::individual::op::KeyOp;

/// Storage row id of the persisted identity delegations. A stable, app-owned
/// name; NOT the Keyhive document ID (H3).
pub const IDENTITY_ROW_ID: &str = "identity";

/// Run 38 — storage row id of the persisted admin/device `KeyOp`s (D-38-4).
/// App-owned name; NOT a Keyhive identifier (H3).
pub const IDENTITY_KEYOPS_ROW_ID: &str = "identity-keyops";

/// The initial content head the identity document is generated over. Run 37
/// binds no content to the document yet (the document's automerge content is
/// later work); the zero digest is the pinned crate's own placeholder shape
/// (its tests generate documents over `[0u8; 32]`).
const INITIAL_CONTENT_HEAD: [u8; 32] = [0u8; 32];

/// Run 38 — the serde type persisted under `FORMAT_KEYHIVE_STATIC_EVENTS_V1`.
type StaticEvents = hive::Events;

/// Cold/admin material produced by the ceremony. Crosses FFI once; the core
/// keeps no copy and writes none of it. Secrets are the 32-byte Ed25519
/// seeds; fingerprints are the lowercase hex of the matching verifying keys
/// (what the persisted delegations name as their delegates).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ColdKeyExport {
    pub primary_admin_secret: Vec<u8>,
    pub primary_admin_fingerprint: String,
    pub recovery_secret: Vec<u8>,
    pub recovery_fingerprint: String,
}

/// Run 38 (D-38-3, device-seed source A1) — the device key material. Crosses
/// FFI once beside `ColdKeyExport`; the core keeps the SIGNER in memory for
/// this process (it is the active agent of the device hive behind the
/// membership counter) and writes the seed nowhere. Custody past the FFI
/// boundary is the shell's (spec §5.2 hardware-backed storage — an Ed25519
/// seed under hardware-protected storage; the pin's only signer is
/// `MemorySigner`, Run 37 §4.1).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DeviceKeyExport {
    pub device_secret: Vec<u8>,
    pub device_fingerprint: String,
}

/// What the ceremony records (plan §4 H5 done-when: "ceremony run records
/// the configured level and cites L-12"). `floor_status` IS the L-12 citation
/// in code form (`policy::FloorStatus` docs).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct IdentityCeremonyRecord {
    /// Storage row the delegations were written under (`IDENTITY_ROW_ID`).
    pub identity_row_id: String,
    /// The configured rooting level, echoed — recorded, not enacted.
    pub rooting_level: RootingLevel,
    /// `policy::delegation_floor_status(rooting_level)` — spec L-12 / §5.2.
    pub floor_status: FloorStatus,
    /// Admin delegations the identity document holds (floor is 2).
    pub admin_delegations: u32,
    /// The app-owned format tag the row was written under.
    pub format_tag: String,
    /// Size of the persisted bytes (for the observation log; no bytes cross).
    pub persisted_bytes: u64,
    pub cold_keys: ColdKeyExport,
    /// Run 38 — the device key (third delegation, `Edit`), exported once.
    pub device_key: DeviceKeyExport,
    /// Run 38 — the row the `KeyOp`s were written under (`IDENTITY_KEYOPS_ROW_ID`).
    pub keyops_row_id: String,
    /// Run 38 — the app-owned tag of the `KeyOp` row.
    pub keyops_format_tag: String,
    /// Run 38 — size of the `KeyOp` row (observation log; no bytes cross).
    pub keyops_persisted_bytes: u64,
}

/// Run 38 — what the ceremony hands back to the core beside the record: the
/// device signer (retained in memory as the device hive's active agent) and
/// the identity document's id (never crosses FFI — H3). Crate-internal.
pub(crate) struct DeviceMaterial {
    pub(crate) signer: MemorySigner,
    pub(crate) identity_doc: DocumentId,
}

/// Run the ceremony against `store`. Refuses (without touching the store) if
/// an identity row already exists — enrollment happens once; recovery and
/// rotation are their own paths (spec §5.2/§6; Run 40).
/// Run 38: the core now calls `run_retaining_device`; this form is kept for
/// the Run 37 tests (test-only from Run 38).
#[cfg(test)]
pub(crate) fn run(store: &dyn DocStore, config: IdentityConfig) -> Result<IdentityCeremonyRecord, CoreError> {
    run_retaining_device(store, config).map(|(record, _)| record)
}

/// Run 38 — the ceremony as the core calls it: the record for the shell plus
/// the `DeviceMaterial` the core retains in memory (device hive active agent).
/// `run` keeps the Run 37 signature for its callers and tests.
pub(crate) fn run_retaining_device(
    store: &dyn DocStore,
    config: IdentityConfig,
) -> Result<(IdentityCeremonyRecord, DeviceMaterial), CoreError> {
    if store.read_tagged(IDENTITY_ROW_ID).map_err(|e| CoreError::Storage(e.to_string()))?.is_some() {
        return Err(CoreError::IdentityAlreadyEnrolled);
    }
    let primary = MemorySigner::generate(&mut rng());
    let recovery = MemorySigner::generate(&mut rng());
    // Run 38 (A1): the device signer is generated here, in memory.
    let device = MemorySigner::generate(&mut rng());
    enroll_with_device(store, config, primary, Some(recovery), device)
}

/// The ceremony body, parametric on the keys so the floor path can be
/// exercised: `recovery = None` generates a document with ONE admin
/// delegation, which the floor refuses before anything is persisted.
/// Run 38: test-only (the floor test); the product path is `enroll_with_device`.
#[cfg(test)]
pub(crate) fn enroll_with(
    store: &dyn DocStore,
    config: IdentityConfig,
    primary: MemorySigner,
    recovery: Option<MemorySigner>,
) -> Result<IdentityCeremonyRecord, CoreError> {
    let device = MemorySigner::generate(&mut rng());
    enroll_with_device(store, config, primary, recovery, device).map(|(record, _)| record)
}

/// Run 38 — the ceremony body with the device signer supplied (A1: generated
/// by `run_retaining_device`; the reload test supplies its own so it can
/// open the device hive afterwards).
pub(crate) fn enroll_with_device(
    store: &dyn DocStore,
    config: IdentityConfig,
    primary: MemorySigner,
    recovery: Option<MemorySigner>,
    device: MemorySigner,
) -> Result<(IdentityCeremonyRecord, DeviceMaterial), CoreError> {
    let primary_fp = hex(&primary.verifying_key().to_bytes());
    let recovery_fp = recovery.as_ref().map(|r| hex(&r.verifying_key().to_bytes())).unwrap_or_default();
    let device_fp = hex(&device.verifying_key().to_bytes());

    let generated = crate::runtime::rt().block_on(generate_identity_doc(primary.clone(), recovery.clone(), device.clone()))?;
    let (delegations, admin_count, keyops, identity_doc) =
        (generated.delegations, generated.admin_count, generated.keyops, generated.identity_doc);

    // H2 — the floor is this app's policy; core enforced nothing here.
    policy::check_delegation_floor(admin_count).map_err(|v| CoreError::Policy(v.to_string()))?;

    // Every certificate and key event is checked as it is decoded from the
    // bytes about to be stored.
    let bytes = hive::encode_events(&delegations);
    hive::delegations(&decode(&bytes)?)?;
    store
        .write_keyhive_static_delegations(IDENTITY_ROW_ID, &bytes)
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    let keyops_bytes = hive::encode_events(&keyops);
    store
        .write_keyhive_static_events(IDENTITY_KEYOPS_ROW_ID, &keyops_bytes)
        .map_err(|e| CoreError::Storage(e.to_string()))?;

    let cold_keys = ColdKeyExport {
        primary_admin_secret: primary.0.to_bytes().to_vec(),
        primary_admin_fingerprint: primary_fp,
        recovery_secret: recovery.map(|r| r.0.to_bytes().to_vec()).unwrap_or_default(),
        recovery_fingerprint: recovery_fp,
    };
    let record = IdentityCeremonyRecord {
        identity_row_id: IDENTITY_ROW_ID.to_string(),
        rooting_level: config.rooting_level,
        floor_status: policy::delegation_floor_status(config.rooting_level),
        admin_delegations: admin_count as u32,
        format_tag: storage::FORMAT_KEYHIVE_STATIC_DELEGATIONS_V1.to_string(),
        persisted_bytes: bytes.len() as u64,
        cold_keys,
        device_key: DeviceKeyExport { device_secret: device.0.to_bytes().to_vec(), device_fingerprint: device_fp },
        keyops_row_id: IDENTITY_KEYOPS_ROW_ID.to_string(),
        keyops_format_tag: storage::FORMAT_KEYHIVE_STATIC_EVENTS_V1.to_string(),
        keyops_persisted_bytes: keyops_bytes.len() as u64,
    };
    Ok((record, DeviceMaterial { signer: device, identity_doc }))
}

/// Run 38 — what the Keyhive half returns.
struct Generated {
    delegations: StaticEvents,
    admin_count: usize,
    keyops: StaticEvents,
    identity_doc: DocumentId,
}

/// The Keyhive half: an in-memory hive whose active agent is the primary
/// admin key; the recovery key's individual is introduced through a contact
/// card (the pinned crate's only path to register a peer) and named as
/// co-parent of the new document. Returns the document's delegation heads in
/// static form plus the number of them that grant `Admin`.
/// Run 38: also the device's individual (same contact-card path), which the
/// primary admin then delegates at `Edit` on the new document (D-38-3); and
/// the three `KeyOp`s as `PrekeysExpanded` static events (D-38-4).
async fn generate_identity_doc(
    primary: MemorySigner,
    recovery: Option<MemorySigner>,
    device: MemorySigner,
) -> Result<Generated, CoreError> {
    let cer = |e: &dyn std::fmt::Debug| CoreError::Ceremony(format!("{e:?}"));
    let admin_hive = new_hive(primary).await?;
    let mut keyops: StaticEvents = Vec::new();
    let primary_card = admin_hive.generate_contact_card().await.map_err(|e| cer(&e))?;
    keyops.push(keyop_event(&primary_card));

    let mut coparents = Vec::new();
    if let Some(recovery) = recovery {
        let recovery_hive = new_hive(recovery).await?;
        let card = recovery_hive.generate_contact_card().await.map_err(|e| cer(&e))?;
        let recovery_id = admin_hive.receive_contact_card(&card).await.map_err(|e| cer(&e))?;
        coparents.push(recovery_id.into());
        keyops.push(keyop_event(&card));
    }

    // Run 38 (D-38-3): the device's individual, introduced the same way.
    let device_hive = new_hive(device).await?;
    let device_card = device_hive.generate_contact_card().await.map_err(|e| cer(&e))?;
    let device_id = admin_hive.receive_contact_card(&device_card).await.map_err(|e| cer(&e))?;
    keyops.push(keyop_event(&device_card));

    let doc_id = admin_hive
        .generate_doc(coparents, nonempty![hive::content_ref(INITIAL_CONTENT_HEAD)])
        .await
        .map_err(|e| cer(&e))?;
    // Run 38 (D-38-3 / OR-1): third delegation — device at `Edit`, issued by
    // the primary admin (active agent), after generate_doc, before the heads
    // are collected. Admin count is unaffected (`can == Admin` only).
    admin_hive
        .add_member(device_id, doc_id, Access::Edit)
        .await
        .map_err(|e| cer(&e))?;
    // Three certificates: two Admin root edges signed by the document's own
    // discarded key, and the device's Edit edge issued by the primary admin.
    let subject: Identifier = doc_id.into();
    let statics = hive::certificates_about(&admin_hive, subject).await?;
    let admin_count = hive::direct_members(&admin_hive, subject).await?.values().filter(|p| **p == Access::Admin).count();
    Ok(Generated { delegations: statics, admin_count, keyops, identity_doc: doc_id })
}

/// Run 38 — a contact card is a `KeyOp`; the reload path ingests it as the
/// `PrekeysExpanded` static event (the card's op is always the add-key op).
/// Run 39 (source read at `90fe4a51`, keyhive.rs L332–341): the premise above
/// is wrong at the pin — `generate_contact_card` returns `KeyOp::Rotate`, so
/// the persisted events are `PrekeyRotated`; ingest accepts either, which is
/// why Run 38 reloaded. Readers match both variants (`hive::prekey_issuer`).
pub(crate) fn keyop_event(card: &ContactCard) -> Event {
    match card.op() {
        KeyOp::Add(add) => StaticEvent::PrekeysExpanded((**add.signed()).clone()),
        KeyOp::Rotate(rot) => StaticEvent::PrekeyRotated((**rot.signed()).clone()),
    }
}

/// Run 38 (D-38-4 / OR-4) — rebuild the identity document inside a hive whose
/// active agent is `signer` (the device key today; a re-imported cold admin
/// at Run 40), from the two persisted rows and no other signer. Ingests the
/// `KeyOp`s first (so the cold delegates resolve), then the delegations; the
/// fixed-point ingest leaves nothing pending when the rows suffice. Returns
/// the hive and the identity document's id (never crosses FFI — H3).
pub(crate) fn reload_with(store: &dyn DocStore, signer: MemorySigner) -> Result<(Hive, DocumentId), CoreError> {
    let (tag, bytes) = store
        .read_tagged(IDENTITY_ROW_ID)
        .map_err(|e| CoreError::Storage(e.to_string()))?
        .ok_or_else(|| CoreError::Ceremony("no identity row".into()))?;
    if tag != storage::FORMAT_KEYHIVE_STATIC_DELEGATIONS_V1 {
        return Err(CoreError::Ceremony(format!("identity row under unexpected tag {tag}")));
    }
    let (ktag, kbytes) = store
        .read_tagged(IDENTITY_KEYOPS_ROW_ID)
        .map_err(|e| CoreError::Storage(e.to_string()))?
        .ok_or_else(|| CoreError::Ceremony("no identity keyops row".into()))?;
    if ktag != storage::FORMAT_KEYHIVE_STATIC_EVENTS_V1 {
        return Err(CoreError::Ceremony(format!("keyops row under unexpected tag {ktag}")));
    }
    let delegations = decode(&bytes)?;
    let keyops = decode_events(&kbytes)?;
    crate::runtime::rt().block_on(reload_into(signer, keyops, delegations, own_op_by_issuer))
}

/// Run 40 (D-40-4) — the product own-op filter: drop the active agent's own
/// `KeyOp` by ISSUER, whichever variant carries it (`PrekeysExpanded` or
/// `PrekeyRotated`; rows hold the latter at the pin — note (o)). The Run 38
/// filter below it is kept, test-only, so B-5 can assert both reload to the
/// same `members()`.
fn own_op_by_issuer(ev: &Event, own: &Identifier) -> bool {
    match ev {
        StaticEvent::PrekeysExpanded(op) => op.issuer() != *own,
        StaticEvent::PrekeyRotated(op) => op.issuer() != *own,
        _ => true,
    }
}

/// Run 38's filter, verbatim (matches `PrekeysExpanded` only) — retained for
/// the D-40-4 / B-5 assertion only.
#[cfg(test)]
fn own_op_run38(ev: &Event, own: &Identifier) -> bool {
    match ev {
        StaticEvent::PrekeysExpanded(op) => op.issuer() != *own,
        _ => true,
    }
}

async fn reload_into(
    signer: MemorySigner,
    keyops: StaticEvents,
    delegations: StaticEvents,
    keep_op: fn(&Event, &Identifier) -> bool,
) -> Result<(Hive, DocumentId), CoreError> {
    let own = id_of(&signer);
    let hive = new_hive(signer).await?;
    // The identity document's id is the issuer of its root delegations (the
    // destroyed ephemeral signer): recover it from the bytes, not from state.
    let subject = hive::root_subject(&delegations)?;
    let doc_id = DocumentId::from(subject);
    let mut events: StaticEvents = keyops
        .into_iter()
        // the active agent's own KeyOp is already known to its hive
        // Run 40 (D-40-4): filtered by issuer, both variants (`own_op_by_issuer`)
        .filter(|ev| keep_op(ev, &own))
        .collect();
    events.extend(delegations);
    let pending = hive.ingest_unsorted_static_events(events).await;
    if !pending.is_empty() {
        return Err(CoreError::Ceremony(format!("reload left {} event(s) pending: {pending:?}", pending.len())));
    }
    if hive::direct_members(&hive, subject).await?.is_empty() {
        return Err(CoreError::Ceremony("identity document not materialised".into()));
    }
    Ok((hive, doc_id))
}

/// Run 40 — what the identity half of recovery hands back to the caller
/// (`groups::DeviceHive::recover`, which continues with the group rows).
/// Crate-internal; the hive is ADMIN-active and lives only for the recovery
/// call (D-40-3 step 6: no field outlives it).
pub(crate) struct Recovered {
    pub(crate) hive: Hive,
    pub(crate) doc_id: DocumentId,
    /// The imported admin's fingerprint (lowercase hex; crosses FFI in the
    /// `RecoveryReport`).
    pub(crate) admin_fingerprint: String,
    /// `members()` of the identity document after the re-delegation.
    pub(crate) members: u32,
    pub(crate) new_device: Identifier,
    /// Every `KeyOp` event now in the `identity-keyops` row (primary,
    /// recovery, old device(s), new device) — B-1: the group persist path
    /// seeds `known_ops` from these.
    pub(crate) identity_keyops: StaticEvents,
}

/// Run 40 (plan v0.1.2 §9 row 6; D-40 record §4 steps 2–4; D-40-1(a),
/// D-40-2, D-40-3(i)) — the identity half of recovery from the cold key.
/// `admin` is the re-imported cold signer (primary or recovery — either is an
/// Admin delegate; built by the one seed→signer constructor,
/// `groups::signer_from_seed`, H4 as amended). Steps: reload the identity
/// document into an admin-active hive from the two rows (`reload_with`,
/// K1: delegate-is-active ingest); verify the admin HOLDS `Admin` on it
/// (else `CoreError::Recovery`, nothing written); introduce `new_device` by
/// contact card and delegate it `Edit` on the document (K2: the admin proves
/// with its own capability); rewrite the identity row from `members()` (the
/// Run 38 shape, sorted by delegate) and the `identity-keyops` row with the
/// new device's op appended — SAME tags (Run 30 rule; rows never re-tagged).
/// The admin seed is never persisted (test
/// `cold_keys_are_exported_and_never_persisted`, extended).
pub(crate) fn recover_identity(store: &dyn DocStore, admin: MemorySigner, new_device: MemorySigner) -> Result<Recovered, CoreError> {
    let admin_id = id_of(&admin);
    let admin_fingerprint = hex(&admin.verifying_key().to_bytes());
    let (hive, doc_id) = reload_with(store, admin)?;
    let subject: Identifier = doc_id.into();
    let held = crate::runtime::rt().block_on(hive::levels_over(&hive, subject))?.get(&admin_id).copied();
    if held != Some(Access::Admin) {
        return Err(CoreError::Recovery("seed is not an admin of this identity".into()));
    }
    // the row's ops, to be extended — read back so the rewrite carries every op
    let (_, kbytes) = store
        .read_tagged(IDENTITY_KEYOPS_ROW_ID)
        .map_err(|e| CoreError::Storage(e.to_string()))?
        .ok_or_else(|| CoreError::Ceremony("no identity keyops row".into()))?;
    let mut keyops = decode_events(&kbytes)?;

    let rer = |e: &dyn std::fmt::Debug| CoreError::Recovery(format!("{e:?}"));
    let (new_device_id, new_device_op, statics, members) = crate::runtime::rt().block_on(async {
        // D-40-3 step 4: introduce the replacement device (the `introduce` shape)
        let device_hive = new_hive(new_device).await?;
        let card = device_hive.generate_contact_card().await.map_err(|e| rer(&e))?;
        // condition 2 (STOP 1 ruling): the device's KeyOp lands in the hive
        // BEFORE its delegation — `receive_contact_card` registers the
        // individual; the delegation below resolves it through `get_agent`.
        let new_device_id: Identifier = hive.receive_contact_card(&card).await.map_err(|e| rer(&e))?.into();
        // Keyline certificates need no group-encryption state, so Keyhive's own
        // add works on the reloaded document (gap G-1); at 2bb83d6 the edge had
        // to be signed by hand and ingested.
        hive.add_member(new_device_id, doc_id, Access::Edit).await.map_err(|e| rer(&e))?;
        let statics = hive::certificates_about(&hive, subject).await?;
        let members = hive::direct_members(&hive, subject).await?.len() as u32;
        Ok::<_, CoreError>((new_device_id, keyop_event(&card), statics, members))
    })?;
    keyops.push(new_device_op);
    let bytes = hive::encode_events(&statics);
    let kbytes = hive::encode_events(&keyops);
    store
        .write_keyhive_static_delegations(IDENTITY_ROW_ID, &bytes)
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    store
        .write_keyhive_static_events(IDENTITY_KEYOPS_ROW_ID, &kbytes)
        .map_err(|e| CoreError::Storage(e.to_string()))?;
    Ok(Recovered { hive, doc_id, admin_fingerprint, members, new_device: new_device_id, identity_keyops: keyops })
}

/// Decode a persisted identity row back into its delegations. Test-only in
/// Run 37 (the round-trip proof); the reload path into a live hive is
/// Run 40's work and lifts the gate then.
/// Run 38 (OR-4): the gate is lifted HERE because
/// `identity_row_reloads_into_device_hive` is green — `reload_with` is the
/// first product caller.
pub(crate) fn decode(bytes: &[u8]) -> Result<StaticEvents, CoreError> {
    hive::decode_events(bytes)
}

/// Run 38 — decode the persisted `KeyOp` row (`FORMAT_KEYHIVE_STATIC_EVENTS_V1`).
pub(crate) fn decode_events(bytes: &[u8]) -> Result<StaticEvents, CoreError> {
    hive::decode_events(bytes)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::SqliteStore;

    fn store(dir: &tempfile::TempDir, file: &str) -> (String, SqliteStore) {
        let path = dir.path().join(file).to_string_lossy().to_string();
        (path.clone(), SqliteStore::open(&path).unwrap())
    }

    /// Plan §9 row 3 done-when (1): two admin delegations; parametric on the
    /// configured level; Edit-rooting records the floor as Safe.
    #[test]
    fn ceremony_creates_identity_doc_with_two_admin_delegations() {
        let dir = tempfile::tempdir().unwrap();
        let (_, s) = store(&dir, "c1.sqlite");
        let rec = run(&s, IdentityConfig { rooting_level: RootingLevel::Edit }).unwrap();
        assert_eq!(rec.admin_delegations, 2);
        assert_eq!(rec.rooting_level, RootingLevel::Edit);
        assert_eq!(rec.floor_status, FloorStatus::Safe);
        assert_eq!(rec.identity_row_id, IDENTITY_ROW_ID);
        assert_eq!(rec.format_tag, storage::FORMAT_KEYHIVE_STATIC_DELEGATIONS_V1);
        assert!(rec.persisted_bytes > 0);
    }

    /// H5 done-when: the configured level is recorded and L-12 is cited —
    /// Admin-rooting carries the floor-withdrawn status; the ceremony still
    /// completes (L-12 is unruled; the status is the citation).
    #[test]
    fn admin_rooting_records_floor_withdrawn_pending_l12() {
        let dir = tempfile::tempdir().unwrap();
        let (_, s) = store(&dir, "c2.sqlite");
        let rec = run(&s, IdentityConfig { rooting_level: RootingLevel::Admin }).unwrap();
        assert_eq!(rec.rooting_level, RootingLevel::Admin);
        assert_eq!(rec.floor_status, FloorStatus::WithdrawnPendingL12);
        assert_eq!(rec.admin_delegations, 2);
    }

    /// Plan §9 row 3 done-when (2): first Keyhive bytes in SQLite under the
    /// NEW tag; they decode, every signature verifies, both delegations grant
    /// Admin from the same ephemeral root, and their delegates are exactly
    /// the two exported fingerprints.
    #[test]
    fn keyhive_bytes_land_under_new_format_tag_and_verify() {
        let dir = tempfile::tempdir().unwrap();
        let (path, s) = store(&dir, "c3.sqlite");
        let rec = run(&s, IdentityConfig { rooting_level: RootingLevel::Edit }).unwrap();
        let conn = rusqlite::Connection::open(&path).unwrap();
        let fmt: String = conn
            .query_row("SELECT format FROM docs WHERE id = ?1", rusqlite::params![IDENTITY_ROW_ID], |r| r.get(0))
            .unwrap();
        assert_eq!(fmt, storage::FORMAT_KEYHIVE_STATIC_DELEGATIONS_V1);
        let (tag, bytes) = s.read_tagged(IDENTITY_ROW_ID).unwrap().unwrap();
        assert_eq!(tag, storage::FORMAT_KEYHIVE_STATIC_DELEGATIONS_V1);
        assert_eq!(bytes.len() as u64, rec.persisted_bytes);
        let dels = hive::delegations(&decode(&bytes).unwrap()).unwrap();
        // Run 38 (D-38-3; record §3(c)-6, the ONE named test-line edit of the
        // run): three delegations — two Admin root edges (no proof) plus the
        // device at Edit, issued by the primary admin with a proof.
        assert_eq!(dels.len(), 3);
        let mut delegates = Vec::new();
        let mut admin_delegates = Vec::new();
        let mut device_delegates = Vec::new();
        for d in &dels {
            match d.payload().power {
                Access::Admin => {
                    assert_eq!(d.issuer(), d.payload().subject, "root edge: signed by the document's own key");
                    admin_delegates.push(hex(&d.payload().audience.to_bytes()));
                }
                Access::Edit => {
                    assert_ne!(d.issuer(), d.payload().subject, "device edge: not a root edge");
                    assert_eq!(hex(&d.issuer().to_bytes()), rec.cold_keys.primary_admin_fingerprint, "issued by the primary admin");
                    device_delegates.push(hex(&d.payload().audience.to_bytes()));
                }
                other => panic!("unexpected level on the identity document: {other:?}"),
            }
            delegates.push(hex(&d.payload().audience.to_bytes()));
        }
        let issuers: std::collections::BTreeSet<_> =
            dels.iter().filter(|d| d.payload().power == Access::Admin).map(|d| d.issuer().to_bytes()).collect();
        assert_eq!(issuers.len(), 1, "both admin delegations issued by the one ephemeral root key");
        let mut want = vec![rec.cold_keys.primary_admin_fingerprint.clone(), rec.cold_keys.recovery_fingerprint.clone()];
        want.sort();
        admin_delegates.sort();
        assert_eq!(admin_delegates, want, "admin delegates are the two cold keys");
        assert_eq!(device_delegates, vec![rec.device_key.device_fingerprint.clone()], "the Edit delegate is the device key");
        assert_eq!(rec.admin_delegations, 2, "the floor count is unaffected by the device delegation");
    }

    /// Run 38 — D-38-4 / OR-4: the test that decides the reload timing.
    /// Run the ceremony with a retained device signer; open a FRESH hive whose
    /// active agent is the device; ingest the persisted KeyOps + delegations;
    /// nothing pending, the document materialises, three members, device at
    /// Edit, admins at Admin.
    #[test]
    fn identity_row_reloads_into_device_hive() {
        let dir = tempfile::tempdir().unwrap();
        let (_, s) = store(&dir, "c7.sqlite");
        let primary = MemorySigner::generate(&mut rng());
        let recovery = MemorySigner::generate(&mut rng());
        let device = MemorySigner::generate(&mut rng());
        let (rec, material) =
            enroll_with_device(&s, IdentityConfig { rooting_level: RootingLevel::Edit }, primary.clone(), Some(recovery.clone()), device.clone())
                .unwrap();
        assert_eq!(rec.keyops_format_tag, storage::FORMAT_KEYHIVE_STATIC_EVENTS_V1);
        assert_eq!(s.read_tagged(IDENTITY_KEYOPS_ROW_ID).unwrap().unwrap().0, storage::FORMAT_KEYHIVE_STATIC_EVENTS_V1);

        let (hive, doc_id) = reload_with(&s, device.clone()).expect("reload from the two rows, no admin signer");
        assert_eq!(doc_id, material.identity_doc, "the identity document id is recovered from the root issuer");
        crate::runtime::rt().block_on(async {
            let doc = hive::direct_members(&hive, doc_id.into()).await.unwrap();
            assert_eq!(doc.len(), 3, "primary admin + recovery + device");
            let level = |signer: &MemorySigner| {
                let id = id_of(&signer);
                doc.get(&id).copied()
            };
            assert_eq!(level(&device), Some(Access::Edit));
            assert_eq!(level(&primary), Some(Access::Admin));
            assert_eq!(level(&recovery), Some(Access::Admin));
        });
    }

    /// Run 40 (plan v0.1.2 §9 row 6; D-40 record `586e73f9…` §4 steps 2–4;
    /// SL-0249 VE(1)) — WRITTEN FIRST. The device seed is LOST (the ceremony's
    /// device signer is dropped); a fresh hive is built from a RE-IMPORTED
    /// cold admin seed (the recovery key — D-40-2) and the two rows alone:
    /// the identity document is found, `members()` reads three, the admin
    /// holds `Admin` (K1: delegate-is-active ingest). Then the re-delegation
    /// (D-40-3 step 4): a new device is introduced and delegated `Edit` by the
    /// admin; both rows are rewritten under the SAME tags (Run 30 rule) and
    /// `members()` reads four; a device-active reload from the NEW seed sees
    /// the same four with the new device at `Edit`.
    #[test]
    fn identity_row_recovers_with_reimported_admin() {
        let dir = tempfile::tempdir().unwrap();
        let (_, s) = store(&dir, "c40.sqlite");
        let primary = MemorySigner::generate(&mut rng());
        let recovery = MemorySigner::generate(&mut rng());
        let device = MemorySigner::generate(&mut rng());
        let (rec, material) =
            enroll_with_device(&s, IdentityConfig { rooting_level: RootingLevel::Edit }, primary.clone(), Some(recovery.clone()), device.clone())
                .unwrap();
        let row_before = s.read_tagged(IDENTITY_ROW_ID).unwrap().unwrap();
        drop(material); // the device seed is gone

        // (i) recovery as read: a fresh hive from the imported admin seed alone
        let admin = crate::groups::signer_from_seed(&rec.cold_keys.recovery_secret).unwrap();
        let (hive, doc_id) = reload_with(&s, admin.clone()).expect("reload from the two rows with the cold admin as active agent");
        assert_eq!(doc_id, material_doc_id(&row_before.1));
        crate::runtime::rt().block_on(async {
            let doc = hive::direct_members(&hive, doc_id.into()).await.unwrap();
            assert_eq!(doc.len(), 3, "primary + recovery + (lost) device");
            let id = id_of(&admin);
            assert_eq!(doc.get(&id).copied(), Some(Access::Admin), "admin capability Admin");
        });
        drop(hive);

        // (ii) re-delegation: the admin enrolls a replacement device at Edit
        let new_device = MemorySigner::generate(&mut rng());
        let new_seed = new_device.0.to_bytes().to_vec();
        let recovered = recover_identity(&s, admin.clone(), new_device.clone()).expect("re-delegation from the cold admin");
        assert_eq!(recovered.doc_id, doc_id);
        assert_eq!(recovered.members, 4, "primary + recovery + old device + new device");
        assert_eq!(recovered.admin_fingerprint, rec.cold_keys.recovery_fingerprint);
        // a seed that is NOT an admin of this identity is refused before anything is written
        let stranger = MemorySigner::generate(&mut rng());
        match recover_identity(&s, stranger, MemorySigner::generate(&mut rng())) {
            Err(CoreError::Recovery(msg)) => assert_eq!(msg, "seed is not an admin of this identity"),
            Err(other) => panic!("expected CoreError::Recovery, got {other:?}"),
            Ok(_) => panic!("expected CoreError::Recovery, got Ok"),
        }
        // rows rewritten under the same tags
        let row_after = s.read_tagged(IDENTITY_ROW_ID).unwrap().unwrap();
        assert_eq!(row_after.0, storage::FORMAT_KEYHIVE_STATIC_DELEGATIONS_V1);
        assert_ne!(row_after.1, row_before.1);
        let dels_after = hive::delegations(&decode(&row_after.1).unwrap()).unwrap();
        assert_eq!(dels_after.len(), 4);
        // STOP 1 (a), condition 4: the ingested edge is the admin's — its issuer
        // fingerprint is the imported admin's, it delegates the new device at Edit
        let new_id = id_of(&new_device);
        let edge = dels_after.iter().find(|d| d.payload().audience == new_id).expect("new device edge persisted");
        assert_eq!(hex(&edge.issuer().to_bytes()), rec.cold_keys.recovery_fingerprint, "issued by the imported admin");
        assert_eq!(edge.payload().power, Access::Edit);
        assert_eq!(recovered.members, 4);
        let kops = s.read_tagged(IDENTITY_KEYOPS_ROW_ID).unwrap().unwrap();
        assert_eq!(kops.0, storage::FORMAT_KEYHIVE_STATIC_EVENTS_V1);
        assert_eq!(decode_events(&kops.1).unwrap().len(), 4);

        // (iii) the Run 39 device path from the NEW seed sees the re-delegated document
        let (hive2, doc_id2) = reload_with(&s, crate::groups::signer_from_seed(&new_seed).unwrap()).unwrap();
        assert_eq!(doc_id2, doc_id);
        crate::runtime::rt().block_on(async {
            let doc = hive::direct_members(&hive2, doc_id2.into()).await.unwrap();
            assert_eq!(doc.len(), 4);
            let level = |signer: &MemorySigner| {
                let id = id_of(&signer);
                doc.get(&id).copied()
            };
            assert_eq!(level(&new_device), Some(Access::Edit));
            assert_eq!(level(&device), Some(Access::Edit), "the lost device's edge stays (item (p), HELD)");
            assert_eq!(level(&primary), Some(Access::Admin));
            assert_eq!(level(&recovery), Some(Access::Admin));
        });
    }

    /// Test helper: the identity document id as `reload_with` recovers it —
    /// the issuer of the row's root delegations.
    fn material_doc_id(row: &[u8]) -> DocumentId {
        DocumentId::from(hive::root_subject(&decode(row).unwrap()).unwrap())
    }

    /// Run 40 (D-40-4, B-5) — the reload's own-op filter is hygiene, not
    /// behaviour: the same rows reloaded with the Run 38 filter (matches
    /// `PrekeysExpanded` only) and with the product filter (by issuer, both
    /// variants) materialise the identity document with identical
    /// `members()` and capabilities.
    #[test]
    fn own_op_filter_by_issuer_reloads_identically_to_run38_filter() {
        let dir = tempfile::tempdir().unwrap();
        let (_, s) = store(&dir, "c40b.sqlite");
        let device = MemorySigner::generate(&mut rng());
        enroll_with_device(
            &s,
            IdentityConfig { rooting_level: RootingLevel::Edit },
            MemorySigner::generate(&mut rng()),
            Some(MemorySigner::generate(&mut rng())),
            device.clone(),
        )
        .unwrap();
        let (_, bytes) = s.read_tagged(IDENTITY_ROW_ID).unwrap().unwrap();
        let (_, kbytes) = s.read_tagged(IDENTITY_KEYOPS_ROW_ID).unwrap().unwrap();
        let own = id_of(&device);
        let keyops = decode_events(&kbytes).unwrap();
        // the rows hold PrekeyRotated at the pin (note (o)): the Run 38 filter drops nothing, the product filter drops the own op
        assert_eq!(keyops.iter().filter(|e| own_op_run38(e, &own)).count(), 3);
        assert_eq!(keyops.iter().filter(|e| own_op_by_issuer(e, &own)).count(), 2);
        let snapshot = |keep: fn(&Event, &Identifier) -> bool| {
            let (hive, doc_id) = crate::runtime::rt()
                .block_on(reload_into(device.clone(), decode_events(&kbytes).unwrap(), decode(&bytes).unwrap(), keep))
                .unwrap();
            crate::runtime::rt().block_on(async {
                let doc = hive::direct_members(&hive, doc_id.into()).await.unwrap();
                let mut v: Vec<(Vec<u8>, Access)> = doc
                    .iter()
                    .map(|(m, p)| (m.to_bytes().to_vec(), *p))
                    .collect();
                v.sort();
                (doc_id, v)
            })
        };
        assert_eq!(snapshot(own_op_run38), snapshot(own_op_by_issuer));
    }

    /// Plan §9 row 3 done-when (3): cold key off-device — the exported seeds
    /// are 32 bytes, differ, and appear NOWHERE in the SQLite file.
    #[test]
    fn cold_keys_are_exported_and_never_persisted() {
        let dir = tempfile::tempdir().unwrap();
        let (path, s) = store(&dir, "c4.sqlite");
        let rec = run(&s, IdentityConfig { rooting_level: RootingLevel::Edit }).unwrap();
        drop(s);
        let ck = &rec.cold_keys;
        assert_eq!(ck.primary_admin_secret.len(), 32);
        assert_eq!(ck.recovery_secret.len(), 32);
        assert_ne!(ck.primary_admin_secret, ck.recovery_secret);
        assert_eq!(ck.primary_admin_fingerprint.len(), 64);
        let file = std::fs::read(&path).unwrap();
        let contains = |needle: &[u8]| file.windows(needle.len()).any(|w| w == needle);
        assert!(!contains(&ck.primary_admin_secret), "primary seed must not be on disk");
        assert!(!contains(&ck.recovery_secret), "recovery seed must not be on disk");
        // and the public halves ARE there (the delegates of the persisted rows)
        let pk = |fp: &str| (0..fp.len()).step_by(2).map(|i| u8::from_str_radix(&fp[i..i + 2], 16).unwrap()).collect::<Vec<u8>>();
        assert!(contains(&pk(&ck.primary_admin_fingerprint)));
        assert!(contains(&pk(&ck.recovery_fingerprint)));

        // Run 40 (D-40-2; kickoff done-when (iii)) — the IMPORT path: the
        // admin seed crosses into recovery and out again without landing;
        // after step 8 the store holds neither cold seed nor either device seed.
        let s = SqliteStore::open(&path).unwrap();
        let (report, live) = crate::groups::DeviceHive::recover(&s, &ck.recovery_secret).unwrap();
        drop(live);
        drop(s);
        let file = std::fs::read(&path).unwrap();
        let contains = |needle: &[u8]| file.windows(needle.len()).any(|w| w == needle);
        assert!(!contains(&ck.primary_admin_secret), "primary seed must not be on disk after recovery");
        assert!(!contains(&ck.recovery_secret), "the IMPORTED recovery seed must not be on disk");
        assert!(!contains(&rec.device_key.device_secret), "the lost device's seed is not on disk either");
        assert!(!contains(&report.device_key.device_secret), "the new device seed is exported, never persisted");
        assert!(contains(&pk(&report.device_key.device_fingerprint)), "its public half is in the rewritten row");

        // Frontier F-1 (step 6) — the document-events row: a document's public
        // events, group-encryption operations included, are written to the
        // store; the device's exported secrets are held in memory only. Neither
        // the device seed nor any exported secret may be on disk afterwards.
        let s = SqliteStore::open(&path).unwrap();
        let device = MemorySigner::generate(&mut rng());
        let device_seed = device.0.to_bytes();
        let (events_bytes, secrets) = crate::runtime::rt().block_on(async {
            let hive: Hive = new_hive(device).await.unwrap();
            let doc = hive.generate_doc(vec![], nonempty![hive::content_ref([1u8; 32])]).await.unwrap();
            hive.try_encrypt_content(doc, &hive::content_ref([2u8; 32]), &[], b"F-1 step 6").await.unwrap();
            let events: Vec<Event> = hive.static_events_for_agent(hive.id()).await.unwrap().into_values().collect();
            assert!(
                events.iter().any(|e| matches!(e, StaticEvent::CgkaOperation(_))),
                "the row carries group-encryption operations"
            );
            (hive::encode_events(&events), hive.export_prekey_secrets().await.to_vec())
        });
        s.write_keyhive_doc_events("f1-doc-events", &events_bytes).unwrap();
        drop(s);
        let mut file = std::fs::read(&path).unwrap();
        if let Ok(wal) = std::fs::read(format!("{path}-wal")) {
            file.extend(wal);
        }
        let contains = |needle: &[u8]| file.windows(needle.len()).any(|w| w == needle);
        assert!(contains(&events_bytes[..64]), "the document-events row is on disk");
        assert!(!contains(&device_seed), "the device seed is not on disk");
        let pairs = hive::secret_pairs(&secrets).unwrap();
        assert!(!pairs.is_empty());
        assert!(pairs.values().all(|sk| !contains(sk)), "no exported secret is on disk");

        // Frontier F-1 (step 7) — the device surface through `Core`: setup,
        // write and rotate each return the device's secrets and stage rows;
        // commit writes the three `f1:` rows; a restore on a new `Core`
        // (standing in for a relaunch) reads everything back. The device seed,
        // every secret export from every stage, and the plaintext test content
        // must be absent from the store; the three rows must be present.
        let core = crate::Core::new(path.clone()).unwrap();
        let setup = core.f1_setup().unwrap();
        core.f1_commit().unwrap();
        let wrote = core.f1_write().unwrap();
        core.f1_commit().unwrap();
        let rotated = core.f1_rotate().unwrap();
        core.f1_commit().unwrap();
        drop(core);
        let f1_seed = setup.device_seed.clone().unwrap();
        let core = crate::Core::new(path.clone()).unwrap();
        let back = core
            .f1_restore(f1_seed.clone(), Some(rotated.prekey_secrets.clone()), crate::f1_device::F1RestoreMode::ImportFirst)
            .unwrap();
        assert!(back.pending.is_empty() && back.reads.len() == 2 && back.reads.iter().all(|r| r.ok), "restore reads everything");
        drop(core);
        let mut file = std::fs::read(&path).unwrap();
        if let Ok(wal) = std::fs::read(format!("{path}-wal")) {
            file.extend(wal);
        }
        let contains = |needle: &[u8]| file.windows(needle.len()).any(|w| w == needle);
        assert!(!contains(&f1_seed), "the F-1 device seed is not on disk");
        for p in [&setup, &wrote, &rotated] {
            let pairs = hive::secret_pairs(&p.prekey_secrets).unwrap();
            assert!(!pairs.is_empty());
            assert!(pairs.values().all(|sk| !contains(sk)), "no F-1 secret from any stage is on disk");
        }
        for text in [&b"F-1 content 1 (setup)"[..], &b"F-1 content 2"[..]] {
            assert!(!contains(text), "no plaintext test content is on disk");
        }
        let s = SqliteStore::open(&path).unwrap();
        for (row, tag) in [
            (crate::f1_device::ROW_DOC, storage::FORMAT_KEYHIVE_DOC_EVENTS_V1),
            (crate::f1_device::ROW_KEYOPS, storage::FORMAT_KEYHIVE_STATIC_EVENTS_V1),
            (crate::f1_device::ROW_CONTENT, storage::FORMAT_KEYHIVE_ENCRYPTED_CONTENT_V2),
        ] {
            assert_eq!(s.read_tagged(row).unwrap().map(|(t, _)| t).as_deref(), Some(tag), "{row} is stored under {tag}");
        }
        drop(s);

        // Frontier F-7 — the synced thread's four `f7:` rows, after setup,
        // showing a code (which makes new keys), starting, adding a member,
        // two messages and a relaunch in between.
        #[cfg(feature = "subduction")]
        crate::f7_tests::no_secret_reaches_the_store(&path);

        // Frontier step 6 — threads synced under the identity itself, on two
        // phones: setup, a copied thread, a message, a linked phone, relaunches.
        // Neither backup key may be on either disk, nor any phone's secrets.
        #[cfg(feature = "subduction")]
        crate::identity_sync_tests::no_secret_reaches_the_store(dir.path());
    }

    /// H2 — first caller of the floor: with one admin delegation the policy
    /// refuses, the refusal maps to `CoreError::Policy`, and nothing is
    /// written.
    #[test]
    fn floor_violation_maps_to_policy_error_and_persists_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (_, s) = store(&dir, "c5.sqlite");
        let primary = MemorySigner::generate(&mut rng());
        match enroll_with(&s, IdentityConfig { rooting_level: RootingLevel::Edit }, primary, None) {
            Err(CoreError::Policy(msg)) => assert_eq!(msg, "delegation floor: 1 admin delegation(s) present, floor is 2"),
            other => panic!("expected CoreError::Policy, got {other:?}"),
        }
        assert!(s.read_tagged(IDENTITY_ROW_ID).unwrap().is_none(), "refused ceremony writes nothing");
    }

    /// Enrollment happens once: a second ceremony is refused and the existing
    /// row is byte-identical afterwards.
    #[test]
    fn second_ceremony_is_refused_and_leaves_the_row_intact() {
        let dir = tempfile::tempdir().unwrap();
        let (_, s) = store(&dir, "c6.sqlite");
        run(&s, IdentityConfig { rooting_level: RootingLevel::Edit }).unwrap();
        let before = s.read_tagged(IDENTITY_ROW_ID).unwrap().unwrap();
        assert!(matches!(
            run(&s, IdentityConfig { rooting_level: RootingLevel::Admin }),
            Err(CoreError::IdentityAlreadyEnrolled)
        ));
        assert_eq!(s.read_tagged(IDENTITY_ROW_ID).unwrap().unwrap(), before);
    }
}
