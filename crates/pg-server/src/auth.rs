//! Per-install secret generation, constant-time token checks, and explicit
//! MT5 account allowlist enforcement for local HTTP and bridge interfaces.

use std::path::Path;

/// Constant-time equality comparison for authentication tokens.
#[must_use]
pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Generates a 256-bit cryptographically random lowercase hex secret (64 chars).
pub fn generate_install_secret() -> Result<String, String> {
    let mut buf = [0u8; 32];
    getrandom::getrandom(&mut buf).map_err(|err| format!("OS CSPRNG failure: {err}"))?;
    let mut out = String::with_capacity(64);
    for byte in buf {
        out.push_str(&format!("{byte:02x}"));
    }
    Ok(out)
}

/// Loads a secret from `env_var` if set, otherwise reads/creates `file_path`.
///
/// Fails closed if a configured env var or existing file is shorter than 16 bytes.
pub fn load_or_create_secret(env_var: &str, file_path: &Path) -> Result<String, String> {
    if let Ok(raw) = std::env::var(env_var) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            if trimmed.len() < 16 {
                return Err(format!("{env_var} must be at least 16 characters long"));
            }
            return Ok(trimmed.to_owned());
        }
    }

    if file_path.exists() {
        let content = std::fs::read_to_string(file_path)
            .map_err(|err| format!("failed reading secret '{}': {err}", file_path.display()))?;
        let trimmed = content.trim();
        if trimmed.len() < 16 {
            return Err(format!(
                "secret file '{}' is invalid or shorter than 16 characters",
                file_path.display()
            ));
        }
        return Ok(trimmed.to_owned());
    }

    let secret = generate_install_secret()?;
    if let Some(parent) = file_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|err| {
                format!("failed creating secret dir '{}': {err}", parent.display())
            })?;
        }
    }
    std::fs::write(file_path, format!("{secret}\n"))
        .map_err(|err| format!("failed writing secret '{}': {err}", file_path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(file_path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(secret)
}

/// Parses a comma-separated MT5 account allowlist in `login@server` format.
pub fn parse_mt5_allowlist(raw: &str) -> Result<Vec<(i64, String)>, String> {
    let mut out = Vec::new();
    for entry in raw.split(',') {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((login_s, server_s)) = trimmed.split_once('@') else {
            return Err(format!(
                "invalid MT5 allowlist entry '{trimmed}': expected 'login@server'"
            ));
        };
        let login = login_s
            .trim()
            .parse::<i64>()
            .map_err(|_| format!("invalid login in MT5 allowlist entry '{trimmed}'"))?;
        let server = server_s.trim();
        if login <= 0 || server.is_empty() {
            return Err(format!(
                "invalid MT5 allowlist entry '{trimmed}': login must be > 0 and server non-empty"
            ));
        }
        out.push((login, server.to_owned()));
    }
    Ok(out)
}

/// Verifies that `(login, server)` is explicitly present in `allowlist`.
pub fn check_mt5_allowlist(
    allowlist: &[(i64, String)],
    login: i64,
    server: &str,
) -> Result<(), String> {
    if login <= 0 || server.trim().is_empty() {
        return Err("MT5 login (> 0) and server must be explicitly configured".to_owned());
    }
    if allowlist.is_empty() {
        return Err(
            "MT5 account allowlist is empty: pass --mt5-allowlist login@server or set PROTOGEN_MT5_ALLOWLIST"
                .to_owned(),
        );
    }
    let allowed = allowlist
        .iter()
        .any(|(l, s)| *l == login && s.as_str() == server);
    if allowed {
        Ok(())
    } else {
        Err(format!(
            "MT5 account {login}@{server} is not in the explicit allowlist"
        ))
    }
}
