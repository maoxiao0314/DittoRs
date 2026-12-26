//! An independent encrypted store. Only ciphertext and public metadata reach SQLite.

pub mod ipc;
pub mod worker;

use std::{
    path::Path,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305,
    aead::{Aead, Payload},
};
use curve25519_dalek::montgomery::MontgomeryPoint;
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};
use thiserror::Error;
use zeroize::Zeroizing;

#[derive(Debug, Error)]
pub enum VaultError {
    #[error("unlock this vault once to enable protected capture")]
    UpgradeRequired,
    #[error("invalid vault recipient")]
    InvalidRecipient,
    #[error("vault is locked")]
    Locked,
    #[error("vault requires a nonempty password and valid positive timeout")]
    InvalidInput,
    #[error("vault authentication failed")]
    Authentication(#[from] chacha20poly1305::Error),
    #[error("vault key derivation failed: {0}")]
    Derivation(#[from] argon2::Error),
    #[error("vault randomness failed: {0}")]
    Random(#[from] getrandom::Error),
    #[error("vault database: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("vault I/O: {0}")]
    Io(#[from] std::io::Error),
}

type Result<T> = std::result::Result<T, VaultError>;
type Cipher = XChaCha20Poly1305;

const HEADER: &[u8] = b"DittoRS vault v1";

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes)?;
    Ok(bytes)
}

fn derive(password: &[u8], salt: &[u8; 16]) -> Result<Cipher> {
    if password.is_empty() {
        return Err(VaultError::InvalidInput);
    }
    let params = Params::new(19 * 1024, 2, 1, Some(32))?;
    let mut key = Zeroizing::new([0u8; 32]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params).hash_password_into(
        password,
        salt,
        &mut key[..],
    )?;
    Ok(Cipher::new((&*key).into()))
}

const RECIPIENT: &[u8] = b"DittoRS vault capture recipient v1";

fn public_key(private: &[u8; 32]) -> [u8; 32] {
    MontgomeryPoint::mul_base_clamped(*private).to_bytes()
}

fn envelope_cipher(
    private: &[u8; 32],
    sender: &[u8; 32],
    recipient: &[u8; 32],
    peer: &[u8; 32],
) -> Result<Cipher> {
    let shared = Zeroizing::new(MontgomeryPoint(*peer).mul_clamped(*private));
    if *shared == MontgomeryPoint([0; 32]) {
        return Err(VaultError::InvalidRecipient);
    }
    let mut input = Zeroizing::new([0u8; 96]);
    input[..32].copy_from_slice(shared.as_bytes());
    input[32..64].copy_from_slice(sender);
    input[64..].copy_from_slice(recipient);
    let key = Zeroizing::new(blake3::derive_key(
        "DittoRS vault sealed capture v1",
        &*input,
    ));
    Ok(Cipher::new((&*key).into()))
}

fn unwrap_recipient(db: &Connection, master: &Cipher) -> Result<(Zeroizing<[u8; 32]>, [u8; 32])> {
    let (public, nonce, wrapped): ([u8; 32], [u8; 24], Vec<u8>) = db.query_row(
        "SELECT public, nonce, wrapped FROM recipient WHERE id=1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let bytes = Zeroizing::new(master.decrypt(
        (&nonce).into(),
        Payload {
            msg: &wrapped,
            aad: RECIPIENT,
        },
    )?);
    let key = Zeroizing::new(
        bytes
            .as_slice()
            .try_into()
            .map_err(|_| VaultError::InvalidRecipient)?,
    );
    if public_key(&key) != public {
        return Err(VaultError::InvalidRecipient);
    }
    Ok((key, public))
}

// An older vault can acquire a write-only public key only after successful authentication.
fn install_recipient(db: &Connection, master: &Cipher) -> Result<()> {
    if db.table_exists(None, c"recipient")? {
        unwrap_recipient(db, master)?;
        return Ok(());
    }
    let key = Zeroizing::new(random::<32>()?);
    let public = public_key(&key);
    let nonce = random::<24>()?;
    let wrapped = master.encrypt(
        (&nonce).into(),
        Payload {
            msg: &*key,
            aad: RECIPIENT,
        },
    )?;
    db.execute_batch(
        "ALTER TABLE entries ADD COLUMN sender BLOB;
         CREATE TABLE recipient (
             id INTEGER PRIMARY KEY CHECK(id=1), public BLOB NOT NULL,
             nonce BLOB NOT NULL, wrapped BLOB NOT NULL
         );",
    )?;
    db.execute(
        "INSERT INTO recipient VALUES(1, ?, ?, ?)",
        params![public, nonce, wrapped],
    )?;
    Ok(())
}

/// Opaque, address-stable allocation for the broker's page-lock operation.
pub struct KeySlot(Cipher);

struct SessionState {
    cipher: Option<KeySlot>,
    deadline: Instant,
}

struct Session {
    state: Arc<Mutex<SessionState>>,
    refresh: mpsc::Sender<Instant>,
}

impl Session {
    fn start(cipher: Cipher, ttl: Duration) -> Result<Self> {
        let mut deadline = Self::expiry(ttl)?;
        let state = Arc::new(Mutex::new(SessionState {
            cipher: Some(KeySlot(cipher)),
            deadline,
        }));
        let weak = Arc::downgrade(&state);
        let (refresh, rx) = mpsc::channel();
        thread::Builder::new()
            .name("vault-expiry".into())
            .spawn(move || {
                loop {
                    let wait = deadline.saturating_duration_since(Instant::now());
                    match rx.recv_timeout(wait) {
                        Ok(next) => deadline = next,
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            let Some(shared) = weak.upgrade() else {
                                break;
                            };
                            let mut guard = shared
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            // Re-check under the lock so a concurrent touch() cannot lose its key.
                            if Instant::now() < guard.deadline {
                                deadline = guard.deadline;
                                continue;
                            }
                            guard.cipher = None;
                            break;
                        }
                    }
                }
                if let Some(shared) = weak.upgrade() {
                    shared
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .cipher = None;
                }
            })?;
        Ok(Self { state, refresh })
    }

    fn expiry(ttl: Duration) -> Result<Instant> {
        Instant::now()
            .checked_add(ttl)
            .filter(|_| !ttl.is_zero())
            .ok_or(VaultError::InvalidInput)
    }

    fn deadline(&self) -> Option<Instant> {
        let guard = self.state.lock().ok()?;
        Some(guard.deadline)
    }

    fn touch(&self, ttl: Duration) -> Result<()> {
        let deadline = Self::expiry(ttl)?;
        let mut guard = self.state.lock().map_err(|_| VaultError::Locked)?;
        if Instant::now() >= guard.deadline {
            guard.cipher = None;
        }
        if guard.cipher.is_none() {
            return Err(VaultError::Locked);
        }
        guard.deadline = deadline;
        self.refresh
            .send(deadline)
            .map_err(|_| VaultError::Locked)?;
        Ok(())
    }

    fn access<T>(&self, action: impl FnOnce(&Cipher) -> Result<T>) -> Result<T> {
        let mut guard = self.state.lock().map_err(|_| VaultError::Locked)?;
        if Instant::now() >= guard.deadline {
            guard.cipher = None;
        }
        action(&guard.cipher.as_ref().ok_or(VaultError::Locked)?.0)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Do not wait for the expiry thread to observe a disconnected channel.
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .cipher = None;
    }
}

const V2: u32 = 2;
fn aad_v2(profile_id: &[u8; 16], entry_id: i64, expires_at_ms: i64) -> [u8; 36] {
    let mut aad = [0; 36];
    aad[..16].copy_from_slice(profile_id);
    aad[16..24].copy_from_slice(&entry_id.to_le_bytes());
    aad[24..28].copy_from_slice(&V2.to_le_bytes());
    aad[28..].copy_from_slice(&expires_at_ms.to_le_bytes());
    aad
}

pub struct Vault {
    db: Connection,
    profile_id: [u8; 16],
    session: Option<Session>,
}

impl Vault {
    /// Create a new vault and unlock it for the initial idle period. Never replace an existing vault.
    pub fn create(dir: &Path, password: &[u8], ttl: Duration) -> Result<Self> {
        let salt = random::<16>()?;
        let nonce = random::<24>()?;
        let cipher = derive(password, &salt)?;
        let verifier = cipher.encrypt(
            (&nonce).into(),
            Payload {
                msg: &[],
                aad: HEADER,
            },
        )?;
        std::fs::create_dir_all(dir)?;
        // Publish only a complete vault. A failed setup must not look initialized on restart.
        let staging = tempfile::NamedTempFile::new_in(dir)?.into_temp_path();
        let mut db = Connection::open(&staging)?;
        db.execute_batch(
            "PRAGMA trusted_schema = OFF;
             PRAGMA secure_delete = ON;",
        )?;
        let profile_id = random::<16>()?;
        let tx = db.transaction()?;
        tx.execute_batch(
            "CREATE TABLE header (
                id INTEGER PRIMARY KEY CHECK(id = 1),
                salt BLOB NOT NULL, nonce BLOB NOT NULL, verifier BLOB NOT NULL,
                profile_id BLOB NOT NULL
             );
             CREATE TABLE entries (
                id INTEGER PRIMARY KEY, nonce BLOB NOT NULL, ciphertext BLOB NOT NULL,
                format_version INTEGER NOT NULL DEFAULT 2,
                expires_at_ms INTEGER NOT NULL DEFAULT 0
             );",
        )?;
        tx.execute(
            "INSERT INTO header VALUES(1, ?, ?, ?, ?)",
            params![salt, nonce, verifier, profile_id],
        )?;
        install_recipient(&tx, &cipher)?;
        let session = Some(Session::start(cipher, ttl)?);
        tx.commit()?;
        drop(db);
        staging
            .persist_noclobber(dir.join("vault.db"))
            .map_err(|e| e.error)?;
        let mut vault = Self::open(dir)?;
        vault.session = session;
        Ok(vault)
    }

    pub fn open(dir: &Path) -> Result<Self> {
        let mut db =
            Connection::open_with_flags(dir.join("vault.db"), OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        db.execute_batch(
            "PRAGMA busy_timeout = 5000;
             PRAGMA trusted_schema = OFF;
             PRAGMA secure_delete = ON;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;",
        )?;
        // Assign an identity once per vault. An intact backup keeps its identity on restore.
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('header') WHERE name='profile_id')",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            tx.execute_batch(
                "ALTER TABLE header ADD COLUMN profile_id BLOB;
                ALTER TABLE entries ADD COLUMN format_version INTEGER NOT NULL DEFAULT 1;
                ALTER TABLE entries ADD COLUMN expires_at_ms INTEGER NOT NULL DEFAULT 0;",
            )?;
            tx.execute(
                "UPDATE header SET profile_id=? WHERE id=1",
                [random::<16>()?],
            )?;
        }
        let profile_id =
            tx.query_row("SELECT profile_id FROM header WHERE id=1", [], |r| r.get(0))?;
        tx.execute(
            "DELETE FROM entries WHERE expires_at_ms > 0 AND expires_at_ms <= ?",
            [jiff::Timestamp::now().as_millisecond()],
        )?;
        tx.commit()?;
        Ok(Self {
            db,
            profile_id,
            session: None,
        })
    }

    pub fn purge_expired(&self) -> Result<usize> {
        Ok(self.db.execute(
            "DELETE FROM entries WHERE expires_at_ms > 0 AND expires_at_ms <= ?",
            [jiff::Timestamp::now().as_millisecond()],
        )?)
    }

    /// Called inside the isolated broker, immediately after a successful unlock.
    pub fn protect_session(
        &self,
        protect: impl FnOnce(&KeySlot) -> std::io::Result<()>,
    ) -> Result<()> {
        let session = self.session.as_ref().ok_or(VaultError::Locked)?;
        let state = session.state.lock().map_err(|_| VaultError::Locked)?;
        protect(state.cipher.as_ref().ok_or(VaultError::Locked)?)?;
        Ok(())
    }

    pub fn unlock(&mut self, password: &[u8], ttl: Duration) -> Result<()> {
        self.lock();
        let (salt, nonce, verifier): ([u8; 16], [u8; 24], Vec<u8>) = self.db.query_row(
            "SELECT salt, nonce, verifier FROM header WHERE id = 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let cipher = derive(password, &salt)?;
        cipher.decrypt(
            (&nonce).into(),
            Payload {
                msg: &verifier,
                aad: HEADER,
            },
        )?;
        let tx = self.db.transaction()?;
        install_recipient(&tx, &cipher)?;
        tx.execute(
            "DELETE FROM entries WHERE expires_at_ms > 0 AND expires_at_ms <= ?",
            [jiff::Timestamp::now().as_millisecond()],
        )?;
        tx.commit()?;
        self.session = Some(Session::start(cipher, ttl)?);
        Ok(())
    }

    pub fn lock(&mut self) {
        self.session = None;
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.session.as_ref().and_then(Session::deadline)
    }

    /// Extend an active session only in response to user activity, never passive capture.
    pub fn touch(&mut self, ttl: Duration) -> Result<()> {
        let session = self.session.as_ref().ok_or(VaultError::Locked)?;
        session.touch(ttl)
    }

    pub fn ids(&self) -> Result<Vec<i64>> {
        let mut stmt = self.db.prepare_cached(
            "SELECT id FROM entries WHERE expires_at_ms=0 OR expires_at_ms>? ORDER BY id DESC",
        )?;
        Ok(stmt
            .query_map([jiff::Timestamp::now().as_millisecond()], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Seal a newly captured entry without loading the session or retaining a decryption key.
    pub fn seal(&mut self, text: &[u8]) -> Result<i64> {
        self.seal_expiring(text, 0)
    }

    pub fn seal_expiring(&mut self, text: &[u8], expires_at_ms: i64) -> Result<i64> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !tx.table_exists(None, c"recipient")? {
            return Err(VaultError::UpgradeRequired);
        }
        let public = tx.query_row("SELECT public FROM recipient WHERE id=1", [], |r| r.get(0))?;
        let private = Zeroizing::new(random::<32>()?);
        let sender = public_key(&private);
        let cipher = envelope_cipher(&private, &sender, &public, &public)?;
        let nonce = random::<24>()?;
        let id: i64 = tx.query_row(
            "SELECT max(0,coalesce(max(id),0))+1 FROM entries",
            [],
            |r| r.get(0),
        )?;
        let ciphertext = cipher.encrypt(
            (&nonce).into(),
            Payload {
                msg: text,
                aad: &aad_v2(&self.profile_id, id, expires_at_ms),
            },
        )?;
        tx.execute(
            "INSERT INTO entries(id, nonce, ciphertext, sender, format_version, expires_at_ms) VALUES(?,?,?,?,?,?)",
            params![id, nonce, ciphertext, sender, V2, expires_at_ms],
        )?;
        tx.commit()?;
        Ok(id)
    }

    pub fn put(&self, id: i64, plaintext: &[u8]) -> Result<()> {
        self.put_expiring(id, plaintext, 0)
    }

    pub fn put_expiring(&self, id: i64, plaintext: &[u8], expires_at_ms: i64) -> Result<()> {
        let session = self.session.as_ref().ok_or(VaultError::Locked)?;
        let nonce = random::<24>()?;
        let ciphertext = session.access(|cipher| {
            Ok(cipher.encrypt(
                (&nonce).into(),
                Payload {
                    msg: plaintext,
                    aad: &aad_v2(&self.profile_id, id, expires_at_ms),
                },
            )?)
        })?;
        self.db.execute(
            "INSERT INTO entries(id, nonce, ciphertext, format_version, expires_at_ms) VALUES(?, ?, ?, ?, ?) ON CONFLICT(id) DO UPDATE SET
             nonce = excluded.nonce, ciphertext = excluded.ciphertext, sender=NULL,
             format_version=excluded.format_version, expires_at_ms=excluded.expires_at_ms",
            params![id, nonce, ciphertext, V2, expires_at_ms],
        )?;
        Ok(())
    }

    /// The plaintext buffer is wiped when the callback returns or unwinds.
    pub fn with_entry<T>(&self, id: i64, read: impl FnOnce(&[u8]) -> T) -> Result<T> {
        let session = self.session.as_ref().ok_or(VaultError::Locked)?;
        let plaintext = session.access(|master| {
            let (nonce, ciphertext, sender, version, expiry) = self.db.query_row(
                "SELECT nonce, ciphertext, sender, format_version, expires_at_ms FROM entries WHERE id = ?",
                [id],
                |r| {
                    Ok((
                        r.get::<_, [u8; 24]>(0)?,
                        r.get::<_, Vec<u8>>(1)?,
                        r.get::<_, Option<[u8; 32]>>(2)?,
                        r.get::<_, u32>(3)?,
                        r.get::<_, i64>(4)?,
                    ))
                },
            )?;
            let envelope;
            let cipher = if let Some(sender) = sender {
                let (private, public) = unwrap_recipient(&self.db, master)?;
                envelope = envelope_cipher(&private, &sender, &public, &sender)?;
                &envelope
            } else {
                master
            };
            let legacy = id.to_le_bytes();
            let bound = aad_v2(&self.profile_id, id, expiry);
            let aad: &[u8] = match (version, expiry) {
                (1, 0) => &legacy,
                (V2, _) => &bound,
                _ => return Err(VaultError::Authentication(chacha20poly1305::Error)),
            };
            let bytes = Zeroizing::new(cipher.decrypt(
                (&nonce).into(),
                Payload { msg: &ciphertext, aad },
            )?);
            if expiry != 0 && expiry <= jiff::Timestamp::now().as_millisecond() {
                return Err(VaultError::Locked);
            }
            Ok(bytes)
        })?;
        Ok(read(&plaintext))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TTL: Duration = Duration::from_secs(60);
    const SECRET: &[u8] = b"synthetic private text";

    #[test]
    fn legacy_direct_and_envelope_ciphertexts_survive_additive_upgrade() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let vault = Vault::create(dir.path(), b"legacy", TTL)?;
        let recipient = vault
            .db
            .query_row("SELECT public FROM recipient", [], |r| r.get(0))?;
        let private = Zeroizing::new(random::<32>()?);
        let sender = public_key(&private);
        let sealed = envelope_cipher(&private, &sender, &recipient, &recipient)?;
        // Produce the exact old schema and authenticate only the little-endian id.
        vault.db.execute_batch(
            "ALTER TABLE entries DROP COLUMN format_version;
             ALTER TABLE entries DROP COLUMN expires_at_ms;
             ALTER TABLE header DROP COLUMN profile_id;",
        )?;
        for id in [4i64, 5] {
            let nonce = random::<24>()?;
            let ciphertext =
                vault
                    .session
                    .as_ref()
                    .ok_or(VaultError::Locked)?
                    .access(|master| {
                        let cipher = if id == 4 { master } else { &sealed };
                        Ok(cipher.encrypt(
                            (&nonce).into(),
                            Payload {
                                msg: SECRET,
                                aad: &id.to_le_bytes(),
                            },
                        )?)
                    })?;
            vault.db.execute(
                "INSERT INTO entries(id,nonce,ciphertext,sender) VALUES(?,?,?,?)",
                params![id, nonce, ciphertext, (id == 5).then_some(sender)],
            )?;
        }
        drop(vault);
        let mut vault = Vault::open(dir.path())?;
        let profile = vault.profile_id;
        vault.unlock(b"legacy", TTL)?;
        for id in [4, 5] {
            vault.with_entry(id, |bytes| assert_eq!(bytes, SECRET))?;
        }
        vault.put(4, b"updated")?;
        let versions: (i32, i32) = vault.db.query_row(
            "SELECT max(format_version),min(format_version) FROM entries",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(versions, (2, 1));
        drop(vault);
        let mut updated = Vault::open(dir.path())?;
        assert_eq!(updated.profile_id, profile);
        updated.unlock(b"legacy", TTL)?;
        updated.with_entry(4, |bytes| assert_eq!(bytes, b"updated"))?;
        updated.with_entry(5, |bytes| assert_eq!(bytes, SECRET))?;
        Ok(())
    }

    #[test]
    fn authenticated_expiry_rejects_extension_removal_and_version_downgrade() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut vault = Vault::create(dir.path(), b"expiry", TTL)?;
        vault.put_expiring(1, SECRET, 1)?;
        let sealed = vault.seal_expiring(SECRET, 1)?;
        assert!(vault.ids()?.is_empty());
        for id in [1, sealed] {
            assert!(matches!(
                vault.with_entry(id, |_| ()),
                Err(VaultError::Locked)
            ));
            for (version, expiry) in [(2, i64::MAX), (2, 0), (1, 0), (3, 0)] {
                vault.db.execute(
                    "UPDATE entries SET expires_at_ms=?,format_version=? WHERE id=?",
                    params![expiry, version, id],
                )?;
                assert!(matches!(
                    vault.with_entry(id, |_| ()),
                    Err(VaultError::Authentication(_))
                ));
            }
        }
        vault.put_expiring(3, SECRET, i64::MAX)?;
        vault.with_entry(3, |data| assert_eq!(data, SECRET))?;
        vault
            .db
            .execute("UPDATE header SET profile_id=zeroblob(16)", [])?;
        drop(vault);
        let mut vault = Vault::open(dir.path())?;
        vault.unlock(b"expiry", TTL)?;
        assert!(matches!(
            vault.with_entry(3, |_| ()),
            Err(VaultError::Authentication(_))
        ));
        Ok(())
    }

    #[test]
    fn explicit_lock_synchronously_removes_the_protected_slot() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut vault = Vault::create(dir.path(), b"lock", TTL)?;
        let session = vault
            .session
            .as_ref()
            .ok_or(VaultError::Locked)?
            .state
            .clone();
        vault.protect_session(|slot| {
            assert!(size_of_val(slot) >= 32);
            Ok(())
        })?;
        vault.lock();
        assert!(session.lock().unwrap().cipher.is_none());
        assert!(matches!(
            vault.protect_session(|_| Ok(())),
            Err(VaultError::Locked)
        ));
        Ok(())
    }

    #[test]
    fn locked_capture_requires_password_to_read_and_authenticates_envelopes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        drop(Vault::create(dir.path(), b"password", TTL)?);
        let mut vault = Vault::open(dir.path())?;
        let id = vault.seal(SECRET)?;
        let other = vault.seal(SECRET)?;
        assert_eq!(vault.ids()?, [other, id]);
        assert!(vault.deadline().is_none_or(|at| at <= Instant::now()));
        assert!(matches!(
            vault.with_entry(id, |_| ()),
            Err(VaultError::Locked)
        ));
        let bytes = std::fs::read(dir.path().join("vault.db"))?;
        assert!(!bytes.windows(SECRET.len()).any(|w| w == SECRET));
        vault.unlock(b"password", TTL)?;
        vault.with_entry(id, |v| assert_eq!(v, SECRET))?;
        vault.db.execute(
            "UPDATE entries SET sender=(SELECT sender FROM entries WHERE id=?) WHERE id=?",
            [other, id],
        )?;
        assert!(matches!(
            vault.with_entry(id, |_| ()),
            Err(VaultError::Authentication(_))
        ));
        vault.db.execute(
            "UPDATE entries SET ciphertext=zeroblob(length(ciphertext)) WHERE id=?",
            [other],
        )?;
        assert!(matches!(
            vault.with_entry(other, |_| ()),
            Err(VaultError::Authentication(_))
        ));
        vault.put(id, b"replacement")?;
        vault.with_entry(id, |v| assert_eq!(v, b"replacement"))?;
        vault.lock();
        vault
            .db
            .execute("UPDATE recipient SET public=zeroblob(32)", [])?;
        assert!(matches!(
            vault.seal(SECRET),
            Err(VaultError::InvalidRecipient)
        ));
        assert!(matches!(
            vault.unlock(b"password", TTL),
            Err(VaultError::InvalidRecipient)
        ));
        Ok(())
    }

    #[test]
    fn v1_migration_requires_authentication_and_preserves_previous_entries() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let vault = Vault::create(dir.path(), b"password", TTL)?;
        vault.put(1, SECRET)?;
        vault
            .db
            .execute_batch("DROP TABLE recipient; ALTER TABLE entries DROP COLUMN sender;")?;
        drop(vault);
        let mut vault = Vault::open(dir.path())?;
        assert!(matches!(
            vault.seal(b"test"),
            Err(VaultError::UpgradeRequired)
        ));
        assert!(vault.unlock(b"wrong", TTL).is_err());
        assert!(!vault.db.table_exists(None, c"recipient")?);
        vault.unlock(b"password", TTL)?;
        vault.with_entry(1, |text| assert_eq!(text, SECRET))?;
        vault.lock();
        assert_eq!(vault.seal(b"new")?, 2);
        Ok(())
    }

    #[test]
    fn user_activity_extends_idle_time_but_never_reopens_a_locked_session() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut vault = Vault::create(dir.path(), b"password", Duration::from_secs(5))?;
        vault.touch(TTL)?;
        assert!(
            vault
                .deadline()
                .is_some_and(|at| at > Instant::now() + Duration::from_secs(50))
        );
        vault.touch(Duration::from_millis(20))?;
        thread::sleep(Duration::from_millis(40));
        assert!(matches!(vault.touch(TTL), Err(VaultError::Locked)));
        assert!(vault.deadline().is_none_or(|at| at <= Instant::now()));
        Ok(())
    }

    #[test]
    fn invalid_timeout_does_not_leave_an_uninitialized_vault() -> Result<()> {
        let dir = tempfile::tempdir()?;
        assert!(matches!(
            Vault::create(dir.path(), b"password", Duration::ZERO),
            Err(VaultError::InvalidInput)
        ));
        assert!(!dir.path().join("vault.db").exists());
        Ok(())
    }

    #[test]
    fn reopen_authenticate_and_lock() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path();
        assert!(Vault::open(path).is_err());
        assert!(matches!(
            Vault::create(path, b"", TTL),
            Err(VaultError::InvalidInput)
        ));
        let vault = Vault::create(path, b"master password", TTL)?;
        vault.put(42, SECRET)?;
        drop(vault);
        let bytes = std::fs::read(path.join("vault.db"))?;
        for value in [SECRET, b"master password"] {
            assert!(!bytes.windows(value.len()).any(|w| w == value));
        }
        assert!(Vault::create(path, b"other", TTL).is_err());
        let mut vault = Vault::open(path)?;
        assert!(matches!(vault.put(42, b"x"), Err(VaultError::Locked)));
        assert!(matches!(
            vault.unlock(b"wrong", TTL),
            Err(VaultError::Authentication(_))
        ));
        assert!(matches!(
            vault.with_entry(42, |_| ()),
            Err(VaultError::Locked)
        ));
        vault.unlock(b"master password", TTL)?;
        vault.with_entry(42, |value| assert_eq!(value, SECRET))?;
        vault.lock();
        assert!(matches!(
            vault.with_entry(42, |_| ()),
            Err(VaultError::Locked)
        ));
        Ok(())
    }

    #[test]
    fn fresh_nonces_and_authenticated_entry_identity() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let vault = Vault::create(dir.path(), b"test", TTL)?;
        let nonce = || {
            vault
                .db
                .query_row("SELECT nonce FROM entries WHERE id=1", [], |r| {
                    r.get::<_, [u8; 24]>(0)
                })
        };
        vault.put(1, SECRET)?;
        let first = nonce()?;
        vault.put(1, SECRET)?;
        assert_ne!(first, nonce()?);
        vault.db.execute("UPDATE entries SET id=2", [])?;
        assert!(matches!(
            vault.with_entry(2, |_| ()),
            Err(VaultError::Authentication(_))
        ));
        vault.db.execute(
            "UPDATE entries SET id=1, ciphertext=zeroblob(length(ciphertext))",
            [],
        )?;
        assert!(matches!(
            vault.with_entry(1, |_| ()),
            Err(VaultError::Authentication(_))
        ));
        Ok(())
    }

    #[test]
    fn idle_timer_destroys_key_without_a_read() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut vault = Vault::create(dir.path(), b"test", Duration::from_millis(20))?;
        let state = &vault.session.as_ref().unwrap().state;
        let limit = Instant::now() + Duration::from_secs(3);
        while state.lock().unwrap().cipher.is_some() {
            assert!(Instant::now() < limit);
            thread::sleep(Duration::from_millis(5));
        }
        assert!(matches!(vault.put(1, SECRET), Err(VaultError::Locked)));
        vault.unlock(b"test", TTL)?;
        vault.put(1, SECRET)?;
        Ok(())
    }
}
