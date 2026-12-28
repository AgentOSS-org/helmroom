//! Encrypts sandbox provider credentials before they reach the database.
// why: the database file is copied into backups and support bundles, so a credential stored there in the clear would travel with it; the key stays in its own file beside the database and is never part of a backup

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use aws_lc_rs::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use helmroom_core::sandbox::SandboxProfileId;
use helmroom_core::{CaptainError, ErrorCode};
use parking_lot::Mutex;
use zeroize::Zeroizing;

/// File name of the key, inside the daemon's data directory.
pub const SANDBOX_KEY_FILE: &str = "sandbox-secrets.key";

const KEY_LEN: usize = 32;
const FORMAT_V1: u8 = 1;

/// Seals and opens credentials with ChaCha20-Poly1305. A sealed value only opens for the profile it was sealed for.
pub struct SecretSealer {
    key: OnceLock<LessSafeKey>,
    key_path: Option<PathBuf>,
    /// Held while the key file is read or created, so two first uses agree on one key.
    loading: Mutex<()>,
}

impl std::fmt::Debug for SecretSealer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretSealer")
            .field("key_path", &self.key_path)
            .finish()
    }
}

fn internal(message: impl Into<String>, hint: impl Into<String>) -> CaptainError {
    CaptainError::new(ErrorCode::Internal, message, hint)
}

fn key_from(bytes: &[u8]) -> Result<LessSafeKey, CaptainError> {
    UnboundKey::new(&CHACHA20_POLY1305, bytes)
        .map(LessSafeKey::new)
        .map_err(|_| {
            internal(
                "The sandbox credential key is not usable.",
                "Remove the key file and store the sandbox credentials again.",
            )
        })
}

fn random_bytes<const N: usize>() -> Result<[u8; N], CaptainError> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).map_err(|err| {
        internal(
            format!("The operating system gave no random bytes: {err}"),
            "Try again.",
        )
    })?;
    Ok(bytes)
}

fn create_key_file(path: &Path, key: &[u8]) -> std::io::Result<()> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(path)?;
    file.write_all(key)?;
    file.sync_all()
}

fn load_or_create_key(path: &Path) -> Result<LessSafeKey, CaptainError> {
    let unusable = |err: &dyn std::fmt::Display| {
        internal(
            format!(
                "The sandbox credential key at {} cannot be used: {err}",
                path.display()
            ),
            "Check that the daemon may read and write its data directory.",
        )
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|err| unusable(&err))?;
    }
    let fresh = Zeroizing::new(random_bytes::<KEY_LEN>()?);
    match create_key_file(path, fresh.as_slice()) {
        Ok(()) => return key_from(fresh.as_slice()),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(err) => return Err(unusable(&err)),
    }
    let mut stored = Zeroizing::new(Vec::new());
    std::fs::File::open(path)
        .and_then(|file| file.take(KEY_LEN as u64 + 1).read_to_end(&mut stored))
        .map_err(|err| unusable(&err))?;
    // why: a key of the wrong size is never replaced, because a new key could not open the credentials already stored
    if stored.len() != KEY_LEN {
        return Err(unusable(&"it is not 32 bytes long"));
    }
    key_from(&stored)
}

impl SecretSealer {
    /// A sealer whose key lives in `data_dir`. The key file is read, or created, the first time a credential is sealed or opened.
    // why: a daemon that never stores a sandbox credential writes no key file and cannot fail to start over one
    #[must_use]
    pub fn in_dir(data_dir: &Path) -> Self {
        Self {
            key: OnceLock::new(),
            key_path: Some(data_dir.join(SANDBOX_KEY_FILE)),
            loading: Mutex::new(()),
        }
    }

    /// Loads the key from the data directory now, creating it if it is not there yet.
    pub fn open_or_create(data_dir: &Path) -> Result<Self, CaptainError> {
        let sealer = Self::in_dir(data_dir);
        sealer.key()?;
        Ok(sealer)
    }

    fn key(&self) -> Result<&LessSafeKey, CaptainError> {
        if let Some(key) = self.key.get() {
            return Ok(key);
        }
        let _loading = self.loading.lock();
        if let Some(key) = self.key.get() {
            return Ok(key);
        }
        let Some(path) = self.key_path.as_deref() else {
            return Err(internal(
                "The sandbox credential key is missing.",
                "Restart the daemon.",
            ));
        };
        let loaded = load_or_create_key(path)?;
        Ok(self.key.get_or_init(|| loaded))
    }

    /// A key that lives only in this process, for a daemon that keeps nothing on disk.
    pub fn ephemeral() -> Result<Self, CaptainError> {
        let fresh = Zeroizing::new(random_bytes::<KEY_LEN>()?);
        Ok(Self {
            key: OnceLock::from(key_from(fresh.as_slice())?),
            key_path: None,
            loading: Mutex::new(()),
        })
    }

    /// Encrypts a credential for one profile. The result is `version || nonce || ciphertext || tag`.
    pub fn seal(
        &self,
        profile_id: &SandboxProfileId,
        plaintext: &[u8],
    ) -> Result<Vec<u8>, CaptainError> {
        let nonce_bytes = random_bytes::<NONCE_LEN>()?;
        let mut in_out = Zeroizing::new(plaintext.to_vec());
        self.key()?
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce_bytes),
                Aad::from(profile_id.as_str().as_bytes()),
                &mut *in_out,
            )
            .map_err(|_| {
                internal(
                    "The sandbox credential could not be encrypted.",
                    "Try again.",
                )
            })?;
        let mut sealed = Vec::with_capacity(1 + NONCE_LEN + in_out.len());
        sealed.push(FORMAT_V1);
        sealed.extend_from_slice(&nonce_bytes);
        sealed.extend_from_slice(&in_out);
        Ok(sealed)
    }

    /// Decrypts a credential. Fails when it was sealed for another profile, with another key, or was altered.
    pub fn open(
        &self,
        profile_id: &SandboxProfileId,
        sealed: &[u8],
    ) -> Result<Zeroizing<String>, CaptainError> {
        let unreadable = || {
            CaptainError::new(
                ErrorCode::Conflict,
                "The stored sandbox credential cannot be decrypted with this daemon's key.",
                "Store the credential on the sandbox profile again.",
            )
        };
        let Some((&FORMAT_V1, rest)) = sealed.split_first() else {
            return Err(unreadable());
        };
        if rest.len() < NONCE_LEN {
            return Err(unreadable());
        }
        let (nonce_bytes, ciphertext) = rest.split_at(NONCE_LEN);
        let nonce = Nonce::try_assume_unique_for_key(nonce_bytes).map_err(|_| unreadable())?;
        let mut in_out = Zeroizing::new(ciphertext.to_vec());
        let plain_len = self
            .key()?
            .open_in_place(
                nonce,
                Aad::from(profile_id.as_str().as_bytes()),
                &mut in_out,
            )
            .map_err(|_| unreadable())?
            .len();
        in_out.truncate(plain_len);
        let text = std::str::from_utf8(&in_out).map_err(|_| unreadable())?;
        Ok(Zeroizing::new(text.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pid(tail: &str) -> SandboxProfileId {
        match SandboxProfileId::parse(&format!("sbx-{tail}")) {
            Ok(id) => id,
            Err(err) => panic!("profile id: {err:?}"),
        }
    }

    #[test]
    fn a_sealed_secret_opens_only_for_its_profile_and_key() -> Result<(), CaptainError> {
        let dir = tempfile::tempdir().map_err(|e| internal(e.to_string(), ""))?;
        let sealer = SecretSealer::open_or_create(dir.path())?;
        let a = pid("0123456789abcdef0123456789abcdef");
        let b = pid("fedcba9876543210fedcba9876543210");
        let sealed = sealer.seal(&a, b"rb_tok_live_secret")?;
        assert!(
            !sealed
                .windows(b"rb_tok".len())
                .any(|window| window == b"rb_tok"),
            "the stored bytes hold no plaintext"
        );
        assert_eq!(sealer.open(&a, &sealed)?.as_str(), "rb_tok_live_secret");
        assert!(
            sealer.open(&b, &sealed).is_err(),
            "another profile cannot open it"
        );

        let again = sealer.seal(&a, b"rb_tok_live_secret")?;
        assert_ne!(sealed, again, "every seal uses a fresh nonce");

        let mut altered = sealed.clone();
        let last = altered.len() - 1;
        altered[last] ^= 1;
        assert!(
            sealer.open(&a, &altered).is_err(),
            "a changed byte is caught"
        );
        assert!(sealer.open(&a, &[]).is_err());
        assert!(sealer.open(&a, &[FORMAT_V1, 1, 2, 3]).is_err());

        // why: the key file is what a restart reads, so a second sealer over the same directory must open old values
        let reopened = SecretSealer::open_or_create(dir.path())?;
        assert_eq!(reopened.open(&a, &sealed)?.as_str(), "rb_tok_live_secret");
        assert!(SecretSealer::ephemeral()?.open(&a, &sealed).is_err());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn the_key_file_is_private_and_a_damaged_one_is_never_replaced() -> Result<(), CaptainError> {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().map_err(|e| internal(e.to_string(), ""))?;
        let _sealer = SecretSealer::open_or_create(dir.path())?;
        let path = dir.path().join(SANDBOX_KEY_FILE);
        let meta = std::fs::metadata(&path).map_err(|e| internal(e.to_string(), ""))?;
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        assert_eq!(meta.len(), KEY_LEN as u64);

        std::fs::write(&path, b"short").map_err(|e| internal(e.to_string(), ""))?;
        assert!(SecretSealer::open_or_create(dir.path()).is_err());
        let kept = std::fs::read(&path).map_err(|e| internal(e.to_string(), ""))?;
        assert_eq!(kept, b"short");
        Ok(())
    }
}
