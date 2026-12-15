
use std::fs;
use std::path::{Path, PathBuf};

use crate::policy::{DEFAULT_POLICY_TOML, Policy};

pub struct Paths {
    pub dir: PathBuf,
    pub policy: PathBuf,
    pub token: PathBuf,
    pub audit: PathBuf,
    pub policy_key: PathBuf,
    pub policy_sig: PathBuf,
    pub macros: PathBuf,
}

impl Paths {
    pub fn resolve() -> Result<Self, String> {
        let dir = match std::env::var_os("DESKD_CONFIG_DIR") {
            Some(d) if !d.is_empty() => PathBuf::from(d),
            _ => default_dir()?,
        };
        Ok(Self::in_dir(dir))
    }

    pub fn in_dir(dir: PathBuf) -> Self {
        Self {
            policy: dir.join("policy.toml"),
            token: dir.join("token"),
            audit: dir.join("audit.jsonl"),
            policy_key: dir.join("policy.key"),
            policy_sig: dir.join("policy.toml.sig"),
            macros: dir.join("macros"),
            dir,
        }
    }
}

fn default_dir() -> Result<PathBuf, String> {
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA")
            .map(|a| PathBuf::from(a).join("deskd"))
            .ok_or_else(|| "APPDATA is not set; set DESKD_CONFIG_DIR".to_string())
    }
    #[cfg(not(windows))]
    {
        if let Some(x) = std::env::var_os("XDG_CONFIG_HOME").filter(|x| !x.is_empty()) {
            return Ok(PathBuf::from(x).join("deskd"));
        }
        std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join(".config").join("deskd"))
            .ok_or_else(|| "HOME is not set; set DESKD_CONFIG_DIR".to_string())
    }
}

pub fn restrict_permissions(path: &Path, is_dir: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        crate::platform::win::acl::restrict_to_current_user(path, is_dir)
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if is_dir { 0o700 } else { 0o600 };
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).map_err(|e| e.to_string())
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (path, is_dir);
        Ok(())
    }
}

pub fn ensure_layout(paths: &Paths) -> Result<(), String> {
    let created = !paths.dir.exists();
    fs::create_dir_all(&paths.dir).map_err(|e| format!("cannot create {}: {e}", paths.dir.display()))?;
    if created {
        restrict_permissions(&paths.dir, true)
            .map_err(|e| format!("cannot restrict {}: {e}", paths.dir.display()))?;
    }
    if !paths.policy.exists() {
        fs::write(&paths.policy, DEFAULT_POLICY_TOML)
            .map_err(|e| format!("cannot write {}: {e}", paths.policy.display()))?;
    }
    Ok(())
}

pub fn load_policy(paths: &Paths) -> Result<Policy, String> {
    Policy::load(&paths.policy)
}

pub fn generate_token() -> Result<String, String> {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).map_err(|e| format!("random source failed: {e}"))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

fn valid_token(t: &str) -> bool {
    t.len() == 64 && t.bytes().all(|c| c.is_ascii_hexdigit())
}

pub fn load_or_create_token(paths: &Paths) -> Result<String, String> {
    if let Ok(existing) = fs::read_to_string(&paths.token) {
        let t = existing.trim().to_string();
        if valid_token(&t) {
            restrict_permissions(&paths.token, false)?;
            return Ok(t);
        }
        return Err(format!(
            "{} is malformed; delete it and deskd will create a new token",
            paths.token.display()
        ));
    }
    let t = generate_token()?;
    fs::write(&paths.token, b"").map_err(|e| format!("cannot create token file: {e}"))?;
    restrict_permissions(&paths.token, false)?;
    fs::write(&paths.token, &t).map_err(|e| format!("cannot write token file: {e}"))?;
    Ok(t)
}

pub fn token_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_shape_and_compare() {
        let a = generate_token().unwrap();
        let b = generate_token().unwrap();
        assert!(valid_token(&a));
        assert_ne!(a, b);
        assert!(token_eq(&a, &a.clone()));
        assert!(!token_eq(&a, &b));
        assert!(!token_eq(&a, &a[..63]));
    }

    #[test]
    fn layout_and_token_roundtrip() {
        let dir = crate::test_tmp().join(format!("deskd-config-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let p = Paths::in_dir(dir.clone());
        ensure_layout(&p).unwrap();
        assert_eq!(load_policy(&p).unwrap(), Policy::default());
        let t1 = load_or_create_token(&p).unwrap();
        let t2 = load_or_create_token(&p).unwrap();
        assert_eq!(t1, t2);
        let _ = fs::remove_dir_all(&dir);
    }
}
