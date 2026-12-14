//! Small helpers with no home of their own.

use std::hash::BuildHasher;

/// `dir`, created if missing.
pub fn ensure_dir(dir: std::path::PathBuf) -> anyhow::Result<std::path::PathBuf> {
    use anyhow::Context;
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    Ok(dir)
}

/// Makes `path` readable by this user only, creating it empty if missing: for files that hold keys.
/// Windows keeps the user's folders private on its own.
pub fn keep_private(path: &std::path::Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        // An existing file isn't opened: closing it would drop SQLite's locks on it.
        match std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?
            }
            made => drop(made?),
        }
    }
    let _ = path;
    Ok(())
}

/// 16 hex digits, different on every call: for ids that only need to be unique, not secret.
pub fn random_id() -> String {
    format!("{:016x}", std::collections::hash_map::RandomState::new().hash_one(std::time::SystemTime::now()))
}

/// Whether `a` equals `b`, taking as long whatever bytes differ: for comparing secrets.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Length of the longest proper prefix of `tag` that `s` ends with.
pub fn partial_suffix(s: &str, tag: &str) -> usize {
    (1..tag.len()).rev().filter(|&k| tag.is_char_boundary(k)).find(|&k| s.ends_with(&tag[..k])).unwrap_or(0)
}
