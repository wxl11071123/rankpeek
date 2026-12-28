//! Keep personal data in a fresh session. Only public data and the rotating
//! anonymous day token may survive normal exit. The parent owns the directory.
use std::{
    io,
    path::{Path, PathBuf},
    sync::OnceLock,
};
use tempfile::TempDir;

// Only the process that acquired the lock and configured its own session sets this.
static SESSION_UI_ROOT: OnceLock<PathBuf> = OnceLock::new();

pub fn ui_root() -> Option<&'static Path> {
    SESSION_UI_ROOT.get().map(PathBuf::as_path)
}

pub fn base() -> PathBuf {
    std::env::temp_dir().join("RankPeek-Portable")
}
pub fn session(dir: &Path) -> io::Result<TempDir> {
    let sessions = dir.join("sessions-v2");
    fs_root(dir)?;
    fs_root(&sessions)?;
    // Only reap our own marked sessions after acquiring the shared process lock.
    for entry in std::fs::read_dir(&sessions)?.flatten() {
        let p = entry.path();
        if entry.file_name().to_string_lossy().starts_with("rp-")
            && plain_dir(&p)
            && p.join(".rankpeek-session").is_file()
        {
            let _ = std::fs::remove_dir_all(&p);
        }
    }
    let temp = tempfile::Builder::new()
        .prefix("rp-")
        .rand_bytes(18)
        .tempdir_in(sessions)?;
    std::fs::write(temp.path().join(".rankpeek-session"), b"2")?;
    Ok(temp)
}
fn plain_dir(path: &Path) -> bool {
    let Ok(meta) = path.symlink_metadata() else {
        return false;
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    meta.is_dir() && !meta.is_symlink()
}
pub fn fs_root(path: &Path) -> io::Result<()> {
    std::fs::create_dir_all(path)?;
    if !plain_dir(path) {
        return Err(io::Error::other("temporary directory is redirected"));
    }
    Ok(())
}
pub fn configure(temp: &TempDir) {
    let base = temp.path();
    let root = base.join("RankPeek-Rust");
    // These overrides are inherited by the overlay process.
    for (key, value) in [
        ("LOCALAPPDATA", base.to_path_buf()),
        ("APPDATA", base.join("Roaming")),
        ("RANKPEEK_UI_DATA_ROOT", root.clone()),
        ("RANKPEEK_LOCAL_DATA_ROOT", root.join("business")),
        ("RANKPEEK_ASSET_CACHE_ROOT", root.join("asset-cache")),
        ("RANKPEEK_LEGACY_STAGING", root.join("legacy-cache")),
        ("RANKPEEK_LEGACY_DB", root.join("disabled/rankpeek.db")),
        ("RANKPEEK_ELECTRON_DATA", root.join("disabled")),
        ("RANKPEEK_MIGRATION_ROOT", root.join("data")),
    ] {
        std::env::set_var(key, value);
    }
    let _ = SESSION_UI_ROOT.set(root);
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sessions_do_not_reuse_personal_data() {
        let dir = tempfile::tempdir().unwrap();
        let session = session(dir.path()).unwrap();
        let p = session.path().to_path_buf();
        std::fs::write(p.join("settings"), "test").unwrap();
        drop(session);
        assert!(!p.exists());
        let crash = super::session(dir.path()).unwrap().keep();
        let unrelated = crash.parent().unwrap().join("rp-unrelated");
        std::fs::create_dir(&unrelated).unwrap();
        let next = super::session(dir.path()).unwrap();
        assert_ne!(next.path(), crash);
        assert!(!crash.exists());
        assert!(unrelated.is_dir());
    }
}
