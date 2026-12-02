use std::fs;
use std::path::{Path, PathBuf};

use crate::util;

/// Converted APKs and imported APKs both survive application restarts.
pub fn scan() -> Result<Vec<PathBuf>, String> {
    scan_directories(&[util::apk_library_dir()], &["apk", "apks"])
}

pub fn scan_aab() -> Result<Vec<PathBuf>, String> {
    scan_directories(&[util::aab_library_dir()], &["aab"])
}

fn scan_directories(directories: &[PathBuf], extensions: &[&str]) -> Result<Vec<PathBuf>, String> {
    let mut paths = Vec::new();
    for directory in directories {
        let entries = match fs::read_dir(directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(format!(
                    "无法读取安装包列表目录 {}：{error}",
                    directory.display()
                ));
            }
        };
        for entry in entries {
            let path = entry
                .map_err(|error| format!("无法读取安装包列表：{error}"))?
                .path();
            if path.is_file() && has_extension(&path, extensions) {
                paths.push(path);
            }
        }
    }
    paths.sort_by_cached_key(|path| util::file_name(path).to_lowercase());
    paths.dedup();
    Ok(paths)
}

fn has_extension(path: &Path, extensions: &[&str]) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extensions
                .iter()
                .any(|allowed| extension.eq_ignore_ascii_case(allowed))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_only_supported_package_extensions() {
        let root =
            std::env::temp_dir().join(format!("androidtool-apk-library-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("demo.apk"), b"apk").unwrap();
        fs::write(root.join("demo.apks"), b"apks").unwrap();
        fs::write(root.join("demo.aab"), b"aab").unwrap();
        fs::write(root.join("notes.txt"), b"notes").unwrap();
        let apks = scan_directories(&[root.clone()], &["apk", "apks"]).unwrap();
        assert_eq!(apks.len(), 2);
        let aabs = scan_directories(&[root.clone()], &["aab"]).unwrap();
        assert_eq!(aabs.len(), 1);
        fs::remove_dir_all(root).unwrap();
    }
}
