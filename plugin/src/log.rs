use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const DATA_DIR_NEW: &str = "YZDepthPro2";
const DATA_DIR_LEGACY: &str = "DepthPro2";

fn is_populated_data_dir(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    ["config.json", "models", "daemon.json"]
        .iter()
        .any(|marker| dir.join(marker).exists())
}

fn bae_root_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .map(|base| PathBuf::from(base).join("BAE"))
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(|home| {
                PathBuf::from(home)
                    .join("Library")
                    .join("Application Support")
                    .join("BAE")
            })
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        std::env::var_os("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .filter(|v| !v.is_empty())
                    .map(|h| PathBuf::from(h).join(".local").join("share"))
            })
            .map(|base| base.join("BAE"))
    }
}

pub fn resolve_base_dir_from(env_override: Option<&Path>, bae_root: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = env_override
        && !dir.as_os_str().is_empty()
    {
        return Some(dir.to_path_buf());
    }
    let root = bae_root?;
    let new_dir = root.join(DATA_DIR_NEW);
    let legacy_dir = root.join(DATA_DIR_LEGACY);
    if is_populated_data_dir(&new_dir) {
        return Some(new_dir);
    }
    if is_populated_data_dir(&legacy_dir) {
        return Some(legacy_dir);
    }
    Some(new_dir)
}

/// Resolves the active YZ Depth pro2 data directory:
/// 1. `YZ_DP2_DATA_DIR` or `DEPTHPRO2_DATA_DIR` (if non-empty)
/// 2. `<bae_root>/YZDepthPro2` if populated (`config.json`, `models`, or `daemon.json`)
/// 3. `<bae_root>/DepthPro2` if populated (preserves existing users' weights)
/// 4. `<bae_root>/YZDepthPro2` for fresh installs
pub fn resolve_base_dir() -> Option<PathBuf> {
    let env_override = std::env::var_os("YZ_DP2_DATA_DIR")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("DEPTHPRO2_DATA_DIR").filter(|v| !v.is_empty()))
        .map(PathBuf::from);
    let root = bae_root_dir();
    resolve_base_dir_from(env_override.as_deref(), root.as_deref())
}

pub fn app_data_dir() -> Option<PathBuf> {
    resolve_base_dir()
}

pub fn log_line(msg: &str) {
    let Some(dir) = app_data_dir() else {
        return;
    };
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = dir.join("plugin.log");
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "[{ts}] [pid={}] {msg}", std::process::id());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_temp_root(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "yz_dp2_log_test_{label}_{}_{nanos}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test root");
        dir
    }

    #[test]
    fn resolve_base_dir_migration_precedence() {
        let root = unique_temp_root("precedence");
        let new_dir = root.join(DATA_DIR_NEW);
        let legacy_dir = root.join(DATA_DIR_LEGACY);
        let override_dir = root.join("custom-override");

        // 1. Fresh install (neither populated) -> YZDepthPro2.
        assert_eq!(
            resolve_base_dir_from(None, Some(&root)),
            Some(new_dir.clone())
        );

        // 2. Populated legacy DepthPro2 only -> reuses DepthPro2.
        fs::create_dir_all(legacy_dir.join("models")).unwrap();
        assert_eq!(
            resolve_base_dir_from(None, Some(&root)),
            Some(legacy_dir.clone())
        );

        // 3. Both populated -> prefers YZDepthPro2.
        fs::create_dir_all(&new_dir).unwrap();
        fs::write(new_dir.join("config.json"), "{}").unwrap();
        assert_eq!(
            resolve_base_dir_from(None, Some(&root)),
            Some(new_dir.clone())
        );

        // 4. Explicit env override always wins.
        assert_eq!(
            resolve_base_dir_from(Some(&override_dir), Some(&root)),
            Some(override_dir.clone())
        );

        let _ = fs::remove_dir_all(&root);
    }
}
