
use std::fs;
use std::path::Path;

use hmac::{Hmac, Mac};
use sha2::Sha256;

use crate::config::{self, Paths};

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignatureState {
    Unsigned,
    Verified,
}

impl SignatureState {
    pub fn as_str(&self) -> &'static str {
        match self {
            SignatureState::Unsigned => "unsigned",
            SignatureState::Verified => "verified",
        }
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    let s = s.trim();
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

pub fn mac(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut m = HmacSha256::new_from_slice(key).expect("HMAC accepts any key length");
    m.update(data);
    m.finalize().into_bytes().to_vec()
}

fn read_key(path: &Path) -> Result<Vec<u8>, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let key = unhex(&text).ok_or_else(|| format!("{} is not hex", path.display()))?;
    if key.len() < 32 {
        return Err(format!("{} is too short", path.display()));
    }
    Ok(key)
}

pub fn sign(paths: &Paths) -> Result<(), String> {
    if !paths.policy_key.exists() {
        let mut k = [0u8; 32];
        getrandom::fill(&mut k).map_err(|e| format!("random source failed: {e}"))?;
        fs::write(&paths.policy_key, "").map_err(|e| format!("cannot create {}: {e}", paths.policy_key.display()))?;
        config::restrict_permissions(&paths.policy_key, false)?;
        fs::write(&paths.policy_key, hex(&k)).map_err(|e| format!("cannot write {}: {e}", paths.policy_key.display()))?;
    }
    let key = read_key(&paths.policy_key)?;
    let data = fs::read(&paths.policy).map_err(|e| format!("cannot read {}: {e}", paths.policy.display()))?;
    crate::policy::Policy::from_toml(&String::from_utf8_lossy(&data))?;
    fs::write(&paths.policy_sig, hex(&mac(&key, &data)) + "\n")
        .map_err(|e| format!("cannot write {}: {e}", paths.policy_sig.display()))
}

pub fn verify(paths: &Paths) -> Result<SignatureState, String> {
    if !paths.policy_key.exists() {
        return Ok(SignatureState::Unsigned);
    }
    let key = read_key(&paths.policy_key)?;
    let data = fs::read(&paths.policy).map_err(|e| format!("cannot read {}: {e}", paths.policy.display()))?;
    let sig_text = fs::read_to_string(&paths.policy_sig).map_err(|_| {
        format!(
            "{} exists but {} is missing; run `deskd sign-policy` after reviewing the policy",
            paths.policy_key.display(),
            paths.policy_sig.display()
        )
    })?;
    let sig = unhex(&sig_text).ok_or("policy signature is not hex")?;
    let mut m = HmacSha256::new_from_slice(&key).expect("HMAC accepts any key length");
    m.update(&data);
    m.verify_slice(&sig).map_err(|_| {
        format!(
            "{} does not match its signature: it was changed after `deskd sign-policy`. Review the file, then sign it again.",
            paths.policy.display()
        )
    })?;
    Ok(SignatureState::Verified)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_matches_rfc4231_case_2() {
        let got = hex(&mac(b"Jefe", b"what do ya want for nothing?"));
        assert_eq!(got, "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
    }

    #[test]
    fn sign_verify_and_detect_tampering() {
        let dir = crate::test_tmp().join(format!("deskd-sign-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let paths = Paths::in_dir(dir.clone());
        config::ensure_layout(&paths).unwrap();
        assert_eq!(verify(&paths).unwrap(), SignatureState::Unsigned);
        sign(&paths).unwrap();
        assert_eq!(verify(&paths).unwrap(), SignatureState::Verified);

        let original = fs::read_to_string(&paths.policy).unwrap();
        fs::write(&paths.policy, original.replace("run_shell = \"deny\"", "run_shell = \"allow\"")).unwrap();
        let err = verify(&paths).unwrap_err();
        assert!(err.contains("does not match its signature"), "{err}");

        fs::write(&paths.policy, &original).unwrap();
        assert_eq!(verify(&paths).unwrap(), SignatureState::Verified);
        fs::remove_file(&paths.policy_sig).unwrap();
        assert!(verify(&paths).unwrap_err().contains("is missing"));

        fs::write(&paths.policy, "default = \"maybe\"").unwrap();
        assert!(sign(&paths).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
