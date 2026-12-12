//! Native LV2 audio-effect discovery and real-time hosting.

pub mod metadata;
pub mod turtle;

use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Returns standard LV2 search directories, or `LV2_PATH` when set and non-empty.
pub fn default_dirs() -> Vec<PathBuf> {
    if let Some(paths) = std::env::var_os("LV2_PATH") {
        let custom: Vec<PathBuf> = std::env::split_paths(&paths)
            .filter(|p| !p.as_os_str().is_empty() && p.is_absolute())
            .collect();
        if !custom.is_empty() {
            return custom;
        }
    }
    let mut dirs = Vec::new();
    if cfg!(target_os = "macos") {
        dirs.extend(std::env::home_dir().map(|h| h.join("Library/Audio/Plug-Ins/LV2")));
        dirs.push("/Library/Audio/Plug-Ins/LV2".into());
        dirs.extend(std::env::home_dir().map(|h| h.join(".lv2")));
        dirs.push("/usr/local/lib/lv2".into());
        dirs.push("/usr/lib/lv2".into());
    } else {
        dirs.extend(std::env::home_dir().map(|h| h.join(".lv2")));
        dirs.push("/usr/local/lib/lv2".into());
        dirs.push("/usr/lib/lv2".into());
    }
    dirs
}

/// Discovers `.lv2` bundle directories under `root` up to depth 8.
pub fn find_bundles(root: &Path) -> Vec<PathBuf> {
    fn walk(root: &Path, depth: u8, seen: &mut HashSet<PathBuf>, bundles: &mut Vec<PathBuf>) {
        if depth == 0 || !root.canonicalize().is_ok_and(|path| seen.insert(path)) {
            return;
        }
        let Ok(entries) = std::fs::read_dir(root) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            match path.extension().and_then(|ext| ext.to_str()) {
                Some("lv2") if path.is_dir() => bundles.push(path),
                Some("vst3" | "clap" | "component" | "lv2") => {}
                _ if path.is_dir() => walk(&path, depth - 1, seen, bundles),
                _ => {}
            }
        }
    }
    let mut bundles = Vec::new();
    if root.is_absolute() {
        walk(root, 8, &mut HashSet::new(), &mut bundles);
    }
    bundles
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_bundles_discovers_lv2_directories_and_skips_other_bundles() {
        let dir = tempfile::tempdir().unwrap();
        let lv2 = dir.path().join("gain.lv2");
        let vst3 = dir.path().join("other.vst3");
        std::fs::create_dir_all(&lv2).unwrap();
        std::fs::create_dir_all(vst3.join("nested.lv2")).unwrap();
        let found = find_bundles(dir.path());
        assert_eq!(found, vec![lv2]);
    }
}
