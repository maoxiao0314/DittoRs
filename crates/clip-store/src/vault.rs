//! An independent encrypted store. Only ciphertext and public metadata reach SQLite.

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
use rusqlite::{Connection, OpenFlags, params};
use thiserror::Error;
use zeroize::Zeroizing;

#[derive(Debug, Error)]
pub enum VaultError {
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

struct Session {
    cipher: Arc<Mutex<Option<Cipher>>>,
    deadline: Instant,
    _cancel_on_drop: mpsc::Sender<()>,
}

impl Session {
    fn start(cipher: Cipher, ttl: Duration) -> Result<Self> {
        let deadline = Instant::now()
            .checked_add(ttl)
            .filter(|_| !ttl.is_zero())
            .ok_or(VaultError::InvalidInput)?;
        let cipher = Arc::new(Mutex::new(Some(cipher)));
        // Each timer can only clear its own key. Dropping the session wakes it early.
        let weak = Arc::downgrade(&cipher);
        let (cancel, rx) = mpsc::channel();
        thread::Builder::new().spawn(move || {
            if rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .is_err()
                && let Some(key) = weak.upgrade()
            {
                *key.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            }
        })?;
        Ok(Self {
            cipher,
            deadline,
            _cancel_on_drop: cancel,
        })
    }

    fn access<T>(&self, action: impl FnOnce(&Cipher) -> Result<T>) -> Result<T> {
        let mut guard = self.cipher.lock().map_err(|_| VaultError::Locked)?;
        if Instant::now() >= self.deadline {
            *guard = None;
        }
        action(guard.as_ref().ok_or(VaultError::Locked)?)
    }
}

pub struct Vault {
    db: Connection,
    session: Option<Session>,
}

impl Vault {
    /// Create a new vault and unlock it for a fixed lifetime. Never replace an existing vault.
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
        let mut db = Connection::open(dir.join("vault.db"))?;
        let tx = db.transaction()?;
        tx.execute_batch(
            "CREATE TABLE header (
                id INTEGER PRIMARY KEY CHECK(id = 1),
                salt BLOB NOT NULL, nonce BLOB NOT NULL, verifier BLOB NOT NULL
             );
             CREATE TABLE entries (
                id INTEGER PRIMARY KEY, nonce BLOB NOT NULL, ciphertext BLOB NOT NULL
             );",
        )?;
        tx.execute(
            "INSERT INTO header VALUES(1, ?, ?, ?)",
            params![salt, nonce, verifier],
        )?;
        let session = Some(Session::start(cipher, ttl)?);
        tx.commit()?;
        Ok(Self { db, session })
    }

    pub fn open(dir: &Path) -> Result<Self> {
        let db =
            Connection::open_with_flags(dir.join("vault.db"), OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        Ok(Self { db, session: None })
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
        self.session = Some(Session::start(cipher, ttl)?);
        Ok(())
    }

    pub fn lock(&mut self) {
        self.session = None;
    }

    pub fn put(&self, id: i64, plaintext: &[u8]) -> Result<()> {
        let session = self.session.as_ref().ok_or(VaultError::Locked)?;
        let nonce = random::<24>()?;
        let ciphertext = session.access(|cipher| {
            Ok(cipher.encrypt(
                (&nonce).into(),
                Payload {
                    msg: plaintext,
                    aad: &id.to_le_bytes(),
                },
            )?)
        })?;
        self.db.execute(
            "INSERT INTO entries VALUES(?, ?, ?) ON CONFLICT(id) DO UPDATE SET
             nonce = excluded.nonce, ciphertext = excluded.ciphertext",
            params![id, nonce, ciphertext],
        )?;
        Ok(())
    }

    /// The plaintext buffer is wiped when the callback returns or unwinds.
    pub fn with_entry<T>(&self, id: i64, read: impl FnOnce(&[u8]) -> T) -> Result<T> {
        let session = self.session.as_ref().ok_or(VaultError::Locked)?;
        session.access(|_| Ok(()))?;
        let (nonce, ciphertext): ([u8; 24], Vec<u8>) = self.db.query_row(
            "SELECT nonce, ciphertext FROM entries WHERE id = ?",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let plaintext = session.access(|cipher| {
            Ok(Zeroizing::new(cipher.decrypt(
                (&nonce).into(),
                Payload {
                    msg: &ciphertext,
                    aad: &id.to_le_bytes(),
                },
            )?))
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
        let key = &vault.session.as_ref().unwrap().cipher;
        let limit = Instant::now() + Duration::from_secs(3);
        while key.lock().unwrap().is_some() {
            assert!(Instant::now() < limit);
            thread::sleep(Duration::from_millis(5));
        }
        assert!(matches!(vault.put(1, SECRET), Err(VaultError::Locked)));
        vault.unlock(b"test", TTL)?;
        vault.put(1, SECRET)?;
        Ok(())
    }
}
