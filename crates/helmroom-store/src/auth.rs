use std::sync::OnceLock;

use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use helmroom_core::error::{CaptainError, ErrorCode};
use zeroize::Zeroizing;

pub const RATE_WINDOW_SECS: i64 = 300;
pub const RATE_MAX_FAILURES: i64 = 5;
pub const RATE_BASE_LOCKOUT_SECS: i64 = 60;
pub const RATE_MAX_LOCKOUT_SECS: i64 = 3600;
pub const SESSION_TTL_SECS: i64 = 12 * 3600;

pub fn hash_password(password: &str) -> Result<String, CaptainError> {
    if password.len() < 10 {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            "Password must be at least 10 characters.",
            "Choose a password with 10 or more characters.",
        ));
    }
    let pw = Zeroizing::new(password.as_bytes().to_vec());
    Argon2::default()
        .hash_password(&pw)
        .map(|h| h.to_string())
        .map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Password hashing failed: {err}"),
                "Retry password creation or check host memory limits.",
            )
        })
}

#[must_use]
pub fn verify_password(password: &str, hash: &str) -> bool {
    let pw = Zeroizing::new(password.as_bytes().to_vec());
    PasswordHash::new(hash)
        .is_ok_and(|parsed| Argon2::default().verify_password(&pw, &parsed).is_ok())
}

pub fn verify_decoy_password(password: &str) {
    static DECOY: OnceLock<String> = OnceLock::new();
    let hash = DECOY.get_or_init(|| {
        // why: equalizes login response timing for unknown operator handles without leaking user existence
        Argon2::default()
            .hash_password(b"captain-decoy-timing-equalizer-never-matches")
            .map(|h| h.to_string())
            .unwrap_or_default()
    });
    if !hash.is_empty() {
        let _ = verify_password(password, hash);
    }
}

pub fn random_hex(num_bytes: usize) -> Result<String, CaptainError> {
    let mut buf = Zeroizing::new(vec![0u8; num_bytes]);
    getrandom::fill(&mut buf).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("OS CSPRNG failed: {err}"),
            "Verify host entropy availability.",
        )
    })?;
    Ok(hex::encode(&*buf))
}

#[must_use]
pub fn hash_token(raw_token: &str) -> String {
    blake3::hash(raw_token.as_bytes()).to_hex().to_string()
}
