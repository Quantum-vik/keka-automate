//! Offline license keys and the machine fingerprint, compatible with 1.0.24's `license.py`: a key
//! is `b64url(payload).b64url(signature)`, Ed25519 over the JSON payload `{n, e, x, p, m}`.

use std::fmt::{self, Write as _};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD_INDIFFERENT;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde::Deserialize;
use sha2::{Digest, Sha256};

/// The seller's public key: `PUBLIC_KEY_HEX` in 1.0.24's `license.py`.
pub const PUBLIC_KEY: [u8; 32] = [
    0x92, 0x27, 0x36, 0x71, 0xbf, 0x7a, 0x92, 0x62, 0x18, 0x59, 0x17, 0x07, 0xc9, 0xce, 0xe6, 0x31,
    0x6e, 0xcc, 0x19, 0x70, 0xa5, 0x2e, 0xfb, 0x1c, 0xd5, 0x95, 0xf0, 0x70, 0x04, 0x65, 0xe7, 0xcf,
];

/// A machine fingerprint: the first 16 hex characters of `sha256(raw OS id)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachineId(String);

impl MachineId {
    /// Hashes a raw OS id; `None` for an empty one (the id is unreadable).
    #[must_use]
    pub fn from_raw_os_id(raw_os_id: &str) -> Option<Self> {
        if raw_os_id.is_empty() {
            return None;
        }
        let mut hex = String::with_capacity(16);
        for byte in &Sha256::digest(raw_os_id.as_bytes())[..8] {
            let _ = write!(hex, "{byte:02x}");
        }
        Some(Self(hex))
    }

    /// The 16 hex characters.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for MachineId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// A key's signed claims.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct LicenseClaims {
    /// `n`: the buyer's name.
    #[serde(rename = "n", default)]
    pub name: String,
    /// `e`: the buyer's email.
    #[serde(rename = "e", default)]
    pub email: String,
    /// `x`: expiry in unix seconds; 0 for a perpetual key.
    #[serde(rename = "x", default)]
    pub expires_at_secs: u64,
    /// `p`: the plan.
    #[serde(rename = "p", default)]
    pub plan: String,
    /// `m`: the machine the key is bound to; empty for any machine.
    #[serde(rename = "m", default)]
    pub bound_machine_id: String,
}

/// The claims if `public_key` signed `license_key` (URL-safe base64, padded or not), it hasn't
/// expired at `now`, and it is unbound or bound to `machine_id`. A bound key fails closed when
/// `machine_id` is `None`.
#[must_use]
pub fn verify_license_key(
    license_key: &str,
    public_key: &[u8; 32],
    machine_id: Option<&MachineId>,
    now: SystemTime,
) -> Option<LicenseClaims> {
    // Drops all whitespace, not just the ends: a key wrapped across lines in an email.
    let license_key: String = license_key.split_whitespace().collect();
    let (payload, signature) = license_key.split_once('.')?;
    let payload = URL_SAFE_NO_PAD_INDIFFERENT.decode(payload).ok()?;
    let signature = URL_SAFE_NO_PAD_INDIFFERENT.decode(signature).ok()?;
    let signature = Signature::from_slice(&signature).ok()?;
    VerifyingKey::from_bytes(public_key)
        .ok()?
        .verify(&payload, &signature)
        .ok()?;
    let claims: LicenseClaims = serde_json::from_slice(&payload).ok()?;
    let is_expired = claims.expires_at_secs != 0
        && now > UNIX_EPOCH + Duration::from_secs(claims.expires_at_secs);
    let is_bound_elsewhere = !claims.bound_machine_id.is_empty()
        && machine_id.map(MachineId::as_str) != Some(claims.bound_machine_id.as_str());
    (!is_expired && !is_bound_elsewhere).then_some(claims)
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    const MANIFEST: &str = include_str!("../../../fixtures/license/manifest.json");

    fn read_manifest() -> Value {
        serde_json::from_str(MANIFEST).unwrap()
    }

    fn decode_hex(hex: &str) -> [u8; 32] {
        let bytes: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        bytes.try_into().unwrap()
    }

    fn find_vector<'manifest>(manifest: &'manifest Value, name: &str) -> &'manifest Value {
        let vectors = manifest["vectors"].as_array().unwrap();
        vectors
            .iter()
            .find(|vector| vector["name"] == name)
            .unwrap()
    }

    #[test]
    fn every_license_vector_gets_python_verdict_and_claims() {
        let manifest = read_manifest();
        let public_key = decode_hex(manifest["public_key_hex"].as_str().unwrap());
        let derivation = &manifest["machine_id_derivation"];
        let host_id = MachineId::from_raw_os_id(derivation["raw"].as_str().unwrap()).unwrap();
        assert_eq!(host_id.as_str(), derivation["machine_id"]);
        assert_eq!(host_id.as_str(), manifest["machine_id"]);

        for vector in manifest["vectors"].as_array().unwrap() {
            let name = vector["name"].as_str().unwrap();
            let machine_id = match vector.get("machine_id") {
                Some(override_id) => {
                    assert_eq!(
                        override_id, "",
                        "{name}: only an unreadable id is overridden"
                    );
                    None
                }
                None => Some(host_id.clone()),
            };
            let key = vector["key"].as_str().unwrap();
            let claims =
                verify_license_key(key, &public_key, machine_id.as_ref(), SystemTime::now());
            assert_eq!(
                claims.is_some(),
                vector["valid"].as_bool().unwrap(),
                "{name}"
            );
            if let Some(claims) = claims {
                let expected: LicenseClaims =
                    serde_json::from_value(vector["claims"].clone()).unwrap();
                assert_eq!(claims, expected, "{name}");
            }
        }
    }

    #[test]
    fn license_key_wrapped_across_lines_still_verifies() {
        let manifest = read_manifest();
        let public_key = decode_hex(manifest["public_key_hex"].as_str().unwrap());
        let key = find_vector(&manifest, "machine_unlocked")["key"]
            .as_str()
            .unwrap();
        let wrapped = format!("{}\r\n  {}", &key[..40], &key[40..]);
        assert!(verify_license_key(&wrapped, &public_key, None, SystemTime::now()).is_some());
    }

    #[test]
    fn key_expires_only_after_its_expiry_second() {
        let manifest = read_manifest();
        let public_key = decode_hex(manifest["public_key_hex"].as_str().unwrap());
        let vector = find_vector(&manifest, "valid_expiring");
        let key = vector["key"].as_str().unwrap();
        let raw_host_id = manifest["machine_id_derivation"]["raw"].as_str().unwrap();
        let host_id = MachineId::from_raw_os_id(raw_host_id);
        let expiry = UNIX_EPOCH + Duration::from_secs(vector["claims"]["x"].as_u64().unwrap());
        let verify_at = |now| verify_license_key(key, &public_key, host_id.as_ref(), now);
        assert!(verify_at(expiry).is_some());
        assert!(verify_at(expiry + Duration::from_secs(1)).is_none());
    }

    #[test]
    fn public_key_equals_the_one_1_0_24_ships() {
        let manifest = read_manifest();
        assert_eq!(
            decode_hex(manifest["real_public_key_hex"].as_str().unwrap()),
            PUBLIC_KEY
        );
    }
}
