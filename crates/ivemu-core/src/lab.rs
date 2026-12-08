//! What names a title in compatibility results: the SHA-1 of its cartridge bytes.
#![forbid(unsafe_code)]

use sha1::{Digest, Sha1};

/// Returns the lowercase hexadecimal SHA-1 digest of `data`.
#[must_use]
pub fn identify(data: &[u8]) -> String {
    Sha1::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}
