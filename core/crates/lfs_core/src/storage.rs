//! Phase 1 storage (Run 30). One storage adapter owns all persisted bytes —
//! the H1 seam. The Phase 0 stub schema (bare `docs(id, bytes)`) is removed;
//! the Phase 1 schema carries an app-owned `format` tag on every row so H1's
//! grep test has its target when 1b opens and Keyhive bytes start landing
//! here. The `DocStore` trait is unchanged from Phase 0 (the seam the plan
//! keeps); the tag is stamped inside the adapter, not threaded through
//! callers. rusqlite 0.41.1 bundled, pinned (plan §2).
use rusqlite::{params, Connection, OptionalExtension};
use std::sync::Mutex;

/// App-owned format tag stamped on every persisted row (H1 discipline).
/// Phase 1 1a persists exactly one format: Automerge `save()` bytes.
/// 1b introduces Keyhive-enveloped rows under their own tag values; existing
/// rows are never rewritten to a new tag — a tag names what the bytes ARE.
pub const FORMAT_AUTOMERGE_SAVE_V1: &str = "automerge.save.v1";

/// The `.kh.v1` tags are new with Keyhive 0.13 on this branch. They replace
/// `.bincode.v1`, whose rows held `bincode` over Keyhive's own types. Keyhive
/// has since dropped that encoding and changed what a delegation signs, so an
/// old row can't be converted; it is refused by its tag and left untouched.
///
/// Run 37 (identity ceremony) — the FIRST Keyhive format, ruled in-run (plan
/// §9 row 3): the certificates about one subject (the
/// identity document or a group), each a signed `KH` frame, back to back:
/// its delegations and the revocations of them. Public proof bytes
/// only — no secrets (the cold keys never enter this adapter; the full
/// `Archive` was rejected because it carries prekey secrets). `.v1` names
/// THAT shape: any upstream change to the frames lands under a new value;
/// existing rows are never re-tagged
/// (a tag names what the bytes ARE — Run 30 rule). This tag is the seam the
/// Consumer Evidence Note v1 measures against.
pub const FORMAT_KEYHIVE_STATIC_DELEGATIONS_V1: &str = "keyhive.static-delegations.kh.v1";

/// Run 38 (D-38-4; tag value RULED in-run under Task 2 (iv)) — the second
/// Keyhive row: `StaticEvent` frames back to back, holding the identity
/// ceremony's admin and device `KeyOp`s as `PrekeysExpanded` events — public prekey
/// material only, the exact type `ingest_unsorted_static_events` consumes.
/// Kept apart from the certificates above, so a separate value;
/// `.v1` names THAT shape; same never-re-tag rule as the delegation tag.
pub const FORMAT_KEYHIVE_STATIC_EVENTS_V1: &str = "keyhive.static-events.kh.v1";

/// Frontier (F-1): `StaticEvent` frames back to back, holding a document's
/// full public event set, including its group-encryption operations. Public
/// material only: no seed and no prekey or leaf secret is ever written here.
pub const FORMAT_KEYHIVE_DOC_EVENTS_V1: &str = "keyhive.doc-events.kh.v1";

/// Frontier (F-1, step 7): `bincode` over `(DocumentId, Vec<(String, [u8; 32],
/// Vec<u8>)>)`: a document's id and its stored ciphertexts (each Keyhive's
/// own canonical bytes), with a label and content ref. Ciphertext and public
/// ids only; no plaintext, seed or secret is ever written here. `.v2` from
/// F-7: a ciphertext names its content by `hive::ContentRef`, not by 32 bare
/// bytes, so a `.v1` row can't be read and is refused by its tag.
pub const FORMAT_KEYHIVE_ENCRYPTED_CONTENT_V2: &str = "keyhive.encrypted-content.kh.v2";

/// Frontier (F-7): `bincode` over `Vec<(Vec<u8>, Vec<u8>)>`: Subduction
/// commits as received or made, each its signed bytes and its ciphertext.
pub const FORMAT_SUBDUCTION_COMMITS_V1: &str = "subduction.loose-commits.v1";

/// Frontier (F-7): `bincode` over `Option<([u8; 32], bool)>`: the shared
/// thread's document id, and whether this device started it.
pub const FORMAT_SYNC_THREAD_V1: &str = "lfs.sync-thread.v1";

/// Frontier (F-7): what one device stores of a synced thread. Public or
/// encrypted material, plus the thread itself as the app stores any document.
/// No seed or secret belongs in here.
pub struct SyncRows {
    /// Keyhive's public events, tag `FORMAT_KEYHIVE_DOC_EVENTS_V1`.
    pub keys: Vec<u8>,
    /// Tag `FORMAT_SUBDUCTION_COMMITS_V1`.
    pub commits: Vec<u8>,
    /// Automerge `save()` bytes.
    pub messages: Vec<u8>,
    /// Tag `FORMAT_SYNC_THREAD_V1`.
    pub thread: Vec<u8>,
}

/// Frontier (step 6): `bincode` over `Vec<(String, [u8; 32], Vec<([u8; 32],
/// String)>)>`: each synced thread's name on this device, its document id, and
/// this device's names for the people in it.
pub const FORMAT_SYNC_THREADS_V1: &str = "lfs.sync-threads.v1";

/// Frontier (step 6): what a device stores of the threads synced under its own
/// identity. As in `SyncRows`, no seed or secret belongs in here.
pub struct IdentitySyncRows {
    /// The identity's own two rows, its keys and its certificates, when they
    /// are to follow what the sync learned.
    pub identity: Option<(Vec<u8>, Vec<u8>)>,
    /// Keyhive's public events, tag `FORMAT_KEYHIVE_DOC_EVENTS_V1`.
    pub keys: Vec<u8>,
    /// Tag `FORMAT_SYNC_THREADS_V1`.
    pub index: Vec<u8>,
    /// For each thread its document id in hex, its commits (tag
    /// `FORMAT_SUBDUCTION_COMMITS_V1`), and its Automerge `save()` bytes.
    pub threads: Vec<(String, Vec<u8>, Vec<u8>)>,
}

pub const ROW_IDENTITY_SYNC_KEYS: &str = "sync:keys";
pub const ROW_IDENTITY_SYNC_THREADS: &str = "sync:threads";

/// The two rows of one thread: its commits and its messages.
pub fn identity_sync_rows_of(thread: &str) -> (String, String) {
    (format!("sync:commits:{thread}"), format!("sync:messages:{thread}"))
}

pub const ROW_SYNC_KEYS: &str = "f7:keys";
pub const ROW_SYNC_COMMITS: &str = "f7:commits";
pub const ROW_SYNC_MESSAGES: &str = "f7:messages";
pub const ROW_SYNC_THREAD: &str = "f7:thread";

/// Run 36 H1 housekeeping (flagged at Run 30): the Keyhive pin label shown in
/// `Core::pins()` lives with the adapter that owns the Keyhive bytes.
/// Run 37 RE-RULED the display string alongside the first format tag: the
/// crates.io version string alone did not identify a git-pinned commit
/// (SL-0242). On this branch Keyhive now comes from crates.io at an exact
/// version, so the version alone identifies it.
pub const PIN_LABEL_KEYHIVE_CORE: &str = "keyhive_core=0.13.0";

// B3 (Phase 0) — force the pin to link, without creating any Keyhive object.
// Relocated from lib.rs in Run 36 (H1 housekeeping); unchanged otherwise.
#[allow(dead_code)]
pub(crate) fn keyhive_core_linked() -> &'static str {
    std::any::type_name::<keyline::power::Power>()
}

pub trait DocStore: Send + Sync {
    fn read(&self, id: &str) -> rusqlite::Result<Option<Vec<u8>>>;
    fn write(&self, id: &str, bytes: &[u8]) -> rusqlite::Result<()>;
    /// Run 37 — read a row with its format tag, so a caller can tell an
    /// Automerge row from a Keyhive row before interpreting the bytes.
    /// Additive; `read` is unchanged (Phase 0/1a callers never see a Keyhive
    /// row under the ids they use).
    fn read_tagged(&self, id: &str) -> rusqlite::Result<Option<(String, Vec<u8>)>>;
    /// Run 37 — write Keyhive static-delegation bytes. The tag is stamped
    /// HERE, never threaded through callers (H1: one adapter owns every
    /// persisted Keyhive byte and its tag). Upsert like `write`.
    fn write_keyhive_static_delegations(&self, id: &str, bytes: &[u8]) -> rusqlite::Result<()>;
    /// Run 38 — write Keyhive static-event bytes (the `KeyOp` row). Tag
    /// stamped HERE (H1), same upsert as the other writes. Additive.
    fn write_keyhive_static_events(&self, id: &str, bytes: &[u8]) -> rusqlite::Result<()>;
    /// Frontier (F-1) — write a document's public event set. Tag stamped here.
    fn write_keyhive_doc_events(&self, id: &str, bytes: &[u8]) -> rusqlite::Result<()>;
    /// Frontier (F-1, step 7) — write stored ciphertexts. Tag stamped here.
    fn write_keyhive_encrypted_content(&self, id: &str, bytes: &[u8]) -> rusqlite::Result<()>;
    /// Frontier (F-7) — write a synced thread's four rows, all or none: a
    /// crash must not leave commits without the keys to open them. Tags
    /// stamped here.
    fn write_sync_rows(&self, rows: &SyncRows) -> rusqlite::Result<()>;
    /// Frontier (step 6) — write everything synced under the identity, all or
    /// none. Tags stamped here.
    fn write_identity_sync_rows(&self, rows: &IdentitySyncRows) -> rusqlite::Result<()>;
    /// Run 39 — the row ids under `prefix`, sorted. The group reload path
    /// enumerates its app-owned rows (`group:<app id>` / `group:<app id>.keyops`)
    /// with it; no format is assumed here — each row's tag is checked by the
    /// reader. Additive (H1: every row reaches SQLite through this trait).
    fn ids_with_prefix(&self, prefix: &str) -> rusqlite::Result<Vec<String>>;
}

pub struct SqliteStore {
    conn: Mutex<Connection>,
}

impl SqliteStore {
    pub fn open(path: &str) -> rusqlite::Result<Self> {
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS docs (
                id     TEXT PRIMARY KEY,
                format TEXT NOT NULL,
                bytes  BLOB NOT NULL
             );",
        )?;
        // Migration: a db created by the Phase 0 stub has `docs(id, bytes)`
        // without the format column. Tag existing rows with the one format
        // Phase 0 ever wrote. Additive; no bytes change.
        let has_format: bool = conn
            .prepare("SELECT 1 FROM pragma_table_info('docs') WHERE name = 'format'")?
            .query_row([], |_| Ok(true))
            .optional()?
            .unwrap_or(false);
        if !has_format {
            conn.execute_batch(&format!(
                "ALTER TABLE docs ADD COLUMN format TEXT NOT NULL DEFAULT '{FORMAT_AUTOMERGE_SAVE_V1}';"
            ))?;
        }
        Ok(Self { conn: Mutex::new(conn) })
    }
}

impl DocStore for SqliteStore {
    fn read(&self, id: &str) -> rusqlite::Result<Option<Vec<u8>>> {
        self.conn
            .lock()
            .unwrap()
            .query_row("SELECT bytes FROM docs WHERE id = ?1", params![id], |r| r.get(0))
            .optional()
    }
    fn write(&self, id: &str, bytes: &[u8]) -> rusqlite::Result<()> {
        self.upsert(id, FORMAT_AUTOMERGE_SAVE_V1, bytes)
    }
    fn read_tagged(&self, id: &str) -> rusqlite::Result<Option<(String, Vec<u8>)>> {
        self.conn
            .lock()
            .unwrap()
            .query_row("SELECT format, bytes FROM docs WHERE id = ?1", params![id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
    }
    fn write_keyhive_static_delegations(&self, id: &str, bytes: &[u8]) -> rusqlite::Result<()> {
        self.upsert(id, FORMAT_KEYHIVE_STATIC_DELEGATIONS_V1, bytes)
    }
    fn write_keyhive_static_events(&self, id: &str, bytes: &[u8]) -> rusqlite::Result<()> {
        self.upsert(id, FORMAT_KEYHIVE_STATIC_EVENTS_V1, bytes)
    }
    fn write_keyhive_doc_events(&self, id: &str, bytes: &[u8]) -> rusqlite::Result<()> {
        self.upsert(id, FORMAT_KEYHIVE_DOC_EVENTS_V1, bytes)
    }
    fn write_keyhive_encrypted_content(&self, id: &str, bytes: &[u8]) -> rusqlite::Result<()> {
        self.upsert(id, FORMAT_KEYHIVE_ENCRYPTED_CONTENT_V2, bytes)
    }
    fn write_identity_sync_rows(&self, rows: &IdentitySyncRows) -> rusqlite::Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        if let Some((keys, certificates)) = &rows.identity {
            put(&tx, crate::ceremony::IDENTITY_KEYOPS_ROW_ID, FORMAT_KEYHIVE_STATIC_EVENTS_V1, keys)?;
            put(&tx, crate::ceremony::IDENTITY_ROW_ID, FORMAT_KEYHIVE_STATIC_DELEGATIONS_V1, certificates)?;
        }
        put(&tx, ROW_IDENTITY_SYNC_KEYS, FORMAT_KEYHIVE_DOC_EVENTS_V1, &rows.keys)?;
        put(&tx, ROW_IDENTITY_SYNC_THREADS, FORMAT_SYNC_THREADS_V1, &rows.index)?;
        for (thread, commits, messages) in &rows.threads {
            let (c, m) = identity_sync_rows_of(thread);
            put(&tx, &c, FORMAT_SUBDUCTION_COMMITS_V1, commits)?;
            put(&tx, &m, FORMAT_AUTOMERGE_SAVE_V1, messages)?;
        }
        tx.commit()
    }
    fn write_sync_rows(&self, rows: &SyncRows) -> rusqlite::Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        for (id, format, bytes) in [
            (ROW_SYNC_KEYS, FORMAT_KEYHIVE_DOC_EVENTS_V1, &rows.keys),
            (ROW_SYNC_COMMITS, FORMAT_SUBDUCTION_COMMITS_V1, &rows.commits),
            (ROW_SYNC_MESSAGES, FORMAT_AUTOMERGE_SAVE_V1, &rows.messages),
            (ROW_SYNC_THREAD, FORMAT_SYNC_THREAD_V1, &rows.thread),
        ] {
            put(&tx, id, format, bytes)?;
        }
        tx.commit()
    }
    fn ids_with_prefix(&self, prefix: &str) -> rusqlite::Result<Vec<String>> {
        let conn = self.conn.lock().unwrap();
        let mut st = conn.prepare("SELECT id FROM docs WHERE substr(id, 1, ?1) = ?2 ORDER BY id")?;
        let rows = st.query_map(params![prefix.chars().count() as i64, prefix], |r| r.get::<_, String>(0))?;
        rows.collect()
    }
}

impl SqliteStore {
    /// The one write path (Run 37: `write` and the Keyhive write share it; the
    /// format is a parameter here and a constant at each trait method).
    fn upsert(&self, id: &str, format: &str, bytes: &[u8]) -> rusqlite::Result<()> {
        put(&self.conn.lock().unwrap(), id, format, bytes)
    }
}

fn put(conn: &Connection, id: &str, format: &str, bytes: &[u8]) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO docs (id, format, bytes) VALUES (?1, ?2, ?3)
         ON CONFLICT(id) DO UPDATE SET format = excluded.format, bytes = excluded.bytes",
        params![id, format, bytes],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// B3 link smoke, relocated from lib.rs in Run 36 (H1 housekeeping).
    #[test]
    fn keyhive_pin_links() {
        assert!(keyhive_core_linked().contains("keyline"));
    }

    /// Run 30 done-when (plan §1): INSERT/SELECT roundtrip under the trait.
    #[test]
    fn roundtrip_under_trait_with_format_tag() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p1.sqlite").to_string_lossy().to_string();
        let store: Box<dyn DocStore> = Box::new(SqliteStore::open(&path).unwrap());
        store.write("d1", b"bytes-1").unwrap();
        assert_eq!(store.read("d1").unwrap().as_deref(), Some(&b"bytes-1"[..]));
        store.write("d1", b"bytes-2").unwrap(); // upsert
        assert_eq!(store.read("d1").unwrap().as_deref(), Some(&b"bytes-2"[..]));
        // H1 target: every row carries the app-owned format tag.
        let conn = Connection::open(&path).unwrap();
        let fmt: String = conn
            .query_row("SELECT format FROM docs WHERE id = 'd1'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(fmt, FORMAT_AUTOMERGE_SAVE_V1);
    }

    /// Run 37 — a Keyhive row and an Automerge row coexist in one table, each
    /// under its own tag; `read` still returns raw bytes; `read_tagged` tells
    /// them apart; a Keyhive write never re-tags an Automerge row.
    #[test]
    fn keyhive_and_automerge_rows_coexist_under_their_own_tags() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p1-tags.sqlite").to_string_lossy().to_string();
        let store: Box<dyn DocStore> = Box::new(SqliteStore::open(&path).unwrap());
        store.write("profile", b"am-bytes").unwrap();
        store.write_keyhive_static_delegations("identity", b"kh-bytes").unwrap();
        assert_eq!(store.read("identity").unwrap().as_deref(), Some(&b"kh-bytes"[..]));
        assert_eq!(
            store.read_tagged("identity").unwrap(),
            Some((FORMAT_KEYHIVE_STATIC_DELEGATIONS_V1.to_string(), b"kh-bytes".to_vec()))
        );
        assert_eq!(
            store.read_tagged("profile").unwrap(),
            Some((FORMAT_AUTOMERGE_SAVE_V1.to_string(), b"am-bytes".to_vec()))
        );
        assert_eq!(store.read_tagged("absent").unwrap(), None);
        assert_ne!(FORMAT_KEYHIVE_STATIC_DELEGATIONS_V1, FORMAT_AUTOMERGE_SAVE_V1);
    }

    /// A Phase 0 stub db (no format column) opens and migrates additively.
    /// Run 39 — the prefix enumeration the group reload uses; sorted, exact
    /// prefix, no wildcard semantics.
    #[test]
    fn ids_with_prefix_enumerates_app_owned_rows() {
        let s = SqliteStore::open(":memory:").unwrap();
        s.write("profile", b"a").unwrap();
        s.write_keyhive_static_delegations("group:b", b"b").unwrap();
        s.write_keyhive_static_events("group:b.keyops", b"c").unwrap();
        s.write_keyhive_static_delegations("group:a", b"d").unwrap();
        s.write("groups", b"e").unwrap();
        assert_eq!(s.ids_with_prefix("group:").unwrap(), vec!["group:a", "group:b", "group:b.keyops"]);
        assert!(s.ids_with_prefix("zzz").unwrap().is_empty());
        assert_eq!(s.ids_with_prefix("").unwrap().len(), 5);
    }

    #[test]
    fn migrates_phase0_stub_schema() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p0.sqlite").to_string_lossy().to_string();
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE docs (id TEXT PRIMARY KEY, bytes BLOB NOT NULL);
                 INSERT INTO docs (id, bytes) VALUES ('old', x'AB');",
            )
            .unwrap();
        }
        let store = SqliteStore::open(&path).unwrap();
        assert_eq!(store.read("old").unwrap().as_deref(), Some(&[0xABu8][..]));
        let conn = Connection::open(&path).unwrap();
        let fmt: String = conn
            .query_row("SELECT format FROM docs WHERE id = 'old'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(fmt, FORMAT_AUTOMERGE_SAVE_V1);
    }
}
