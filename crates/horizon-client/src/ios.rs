//! iOS: what the command line, the working directory and the data folders are on a desktop.
//!
//! An iOS app starts with no arguments, with `/` as its working directory, and may write only
//! below `$HOME`, the app's container. The desktop game keeps its saves, `options.txt` and caches
//! in the working directory and reads the prepared resources from `.local/horizon-client/26.3`
//! of it, so [`enter_sandbox`] moves the process into the game folder before anything looks at
//! the working directory (`entry::main_with`):
//!
//! ```text
//! Documents/                         shown by the Files app (UIFileSharingEnabled)
//!   horizon-client/26.3/             the prepared resources: the player copies them here
//!   saves/  options.txt  ...         as on a desktop
//! Library/Application Support/horizon/   logs and crash reports (`logging::game_home`)
//! ```
//!
//! The module builds on every platform so its rules are tested on a desktop; only iOS calls
//! [`enter_sandbox`].
use std::path::{Path, PathBuf};

/// The render distance a first start on a phone uses: the desktop's 12 chunks keep a phone's
/// memory (iOS ends an app that holds more than about 2 to 3 GB) and its GPU busy.
pub const DEFAULT_RENDER_DISTANCE: i32 = 6;

/// The app's container (`NSHomeDirectory()`); iOS sets `HOME` to it.
fn container() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

/// `Documents/` of a container.
pub fn documents_in(container: &Path) -> PathBuf {
    container.join("Documents")
}

/// The game folder of a container.
pub fn game_dir_in(container: &Path) -> PathBuf {
    documents_in(container)
}

/// The game folder of this app.
pub fn game_dir() -> Option<PathBuf> {
    container().map(|c| game_dir_in(&c))
}

/// Where the prepared resources are looked for, relative to the game folder (the working
/// directory once [`enter_sandbox`] ran): visible in the Files app, unlike the desktop's `.local`.
pub fn default_resources() -> PathBuf {
    Path::new("horizon-client").join(horizon_core::VANILLA_VERSION)
}

/// Makes the game folder and moves the process into it. Returns the folder, or what stopped it.
pub fn enter_sandbox() -> Result<PathBuf, String> {
    let dir = game_dir().ok_or_else(|| "HOME is not set".to_owned())?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    std::env::set_current_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(dir)
}

/// Applies iOS fullscreen landscape presentation preferences to window attributes.
pub fn configure_window(
    attributes: winit::window::WindowAttributes,
) -> winit::window::WindowAttributes {
    #[cfg(target_os = "ios")]
    let attributes = {
        use winit::platform::ios::{ScreenEdge, ValidOrientations, WindowAttributesExtIOS};
        attributes
            .with_valid_orientations(ValidOrientations::Landscape)
            .with_prefers_status_bar_hidden(true)
            .with_prefers_home_indicator_hidden(true)
            .with_preferred_screen_edges_deferring_system_gestures(ScreenEdge::ALL)
    };
    attributes
}

const RESOURCES_MANIFEST: &str = "horizon-resources.json";

/// Scans `game_dir/*.zip` for a prepared-resources archive (containing `horizon-resources.json` at
/// archive root, under `<VANILLA_VERSION>/`, or under `horizon-client/<VANILLA_VERSION>/`), safely
/// extracts it into `target`, verifies `target/horizon-resources.json`, and deletes the consumed
/// `.zip` to save device storage. Returns `Ok(true)` if an archive was extracted, `Ok(false)` if
/// resources already exist or no matching archive was found, or `Err` on unsafe/failed extraction.
pub fn extract_resources_zip_in(game_dir: &Path, target: &Path) -> Result<bool, String> {
    if target.join(RESOURCES_MANIFEST).is_file() {
        return Ok(false);
    }
    let entries = match std::fs::read_dir(game_dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("{}: {e}", game_dir.display())),
    };
    let mut zips: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|path| {
            path.is_file()
                && !path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("._"))
                && path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
        })
        .collect();
    zips.sort();

    for zip_path in zips {
        let Ok(file) = std::fs::File::open(&zip_path) else {
            continue;
        };
        let Ok(mut archive) = zip::ZipArchive::new(file) else {
            continue;
        };
        let Some(prefix) = find_resources_prefix(&mut archive) else {
            continue;
        };
        validate_archive_entries(&mut archive, &zip_path)?;
        extract_archive_with_prefix(&mut archive, &prefix, target, &zip_path)?;
        if !target.join(RESOURCES_MANIFEST).is_file() {
            return Err(format!(
                "{}: extracted archive is missing {RESOURCES_MANIFEST}",
                zip_path.display()
            ));
        }
        if let Err(e) = std::fs::remove_file(&zip_path) {
            log::warn!(
                "Horizon: extracted resources but could not remove {}: {e}",
                zip_path.display()
            );
        }
        return Ok(true);
    }
    Ok(false)
}

fn is_macos_metadata(raw_name: &str) -> bool {
    raw_name.split(['/', '\\']).any(|part| {
        part == "__MACOSX" || part == ".DS_Store" || (part.starts_with("._") && part.len() > 2)
    })
}

fn manifest_prefix(enclosed: &Path) -> Option<PathBuf> {
    let version = horizon_core::VANILLA_VERSION;
    if enclosed == Path::new(RESOURCES_MANIFEST) {
        Some(PathBuf::new())
    } else if enclosed == Path::new(version).join(RESOURCES_MANIFEST) {
        Some(PathBuf::from(version))
    } else if enclosed
        == Path::new("horizon-client")
            .join(version)
            .join(RESOURCES_MANIFEST)
    {
        Some(Path::new("horizon-client").join(version))
    } else {
        None
    }
}

fn find_resources_prefix(archive: &mut zip::ZipArchive<std::fs::File>) -> Option<PathBuf> {
    for i in 0..archive.len() {
        let Ok(entry) = archive.by_index(i) else {
            continue;
        };
        let Ok(name) = entry.name() else {
            continue;
        };
        if is_macos_metadata(name.as_ref()) || entry.is_dir() || entry.is_symlink() {
            continue;
        }
        if let Some(prefix) = entry.enclosed_name().and_then(|p| manifest_prefix(&p)) {
            return Some(prefix);
        }
    }
    None
}

fn validate_archive_entries(
    archive: &mut zip::ZipArchive<std::fs::File>,
    zip_path: &Path,
) -> Result<(), String> {
    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| format!("{}: {e}", zip_path.display()))?;
        let name = entry
            .name()
            .map_err(|e| format!("{}: {e}", zip_path.display()))?;
        if is_macos_metadata(name.as_ref()) {
            continue;
        }
        if entry.is_symlink() {
            return Err(format!(
                "{}: refusing symlink entry {:?}",
                zip_path.display(),
                name.as_ref()
            ));
        }
        if entry.enclosed_name().is_none() {
            return Err(format!(
                "{}: refusing unsafe path entry {:?}",
                zip_path.display(),
                name.as_ref()
            ));
        }
    }
    Ok(())
}

fn extract_archive_with_prefix(
    archive: &mut zip::ZipArchive<std::fs::File>,
    prefix: &Path,
    target: &Path,
    zip_path: &Path,
) -> Result<(), String> {
    std::fs::create_dir_all(target).map_err(|e| format!("{}: {e}", target.display()))?;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("{}: {e}", zip_path.display()))?;
        let name = entry
            .name()
            .map_err(|e| format!("{}: {e}", zip_path.display()))?
            .into_owned();
        if is_macos_metadata(&name) {
            continue;
        }
        let enclosed = entry.enclosed_name().ok_or_else(|| {
            format!(
                "{}: refusing unsafe path entry {:?}",
                zip_path.display(),
                name
            )
        })?;
        let rel = if prefix.as_os_str().is_empty() {
            enclosed.as_path()
        } else {
            let Ok(stripped) = enclosed.strip_prefix(prefix) else {
                continue;
            };
            stripped
        };
        if rel.as_os_str().is_empty() {
            continue;
        }
        let dest = target.join(rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&dest).map_err(|e| format!("{}: {e}", dest.display()))?;
        } else {
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("{}: {e}", parent.display()))?;
            }
            let mut out =
                std::fs::File::create(&dest).map_err(|e| format!("{}: {e}", dest.display()))?;
            std::io::copy(&mut entry, &mut out).map_err(|e| format!("{}: {e}", dest.display()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct Scratch(PathBuf);
    impl Scratch {
        fn new(label: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "horizon-ios-test-{label}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let file = std::fs::File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default();
        for &(name, data) in entries {
            zip.start_file(name, opts).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn the_game_folder_is_in_documents_so_the_files_app_shows_it() {
        let dir = game_dir_in(Path::new("/var/mobile/Containers/Data/Application/ABC"));
        assert_eq!(
            dir,
            Path::new("/var/mobile/Containers/Data/Application/ABC/Documents")
        );
    }

    #[test]
    fn the_resources_are_not_in_a_hidden_folder() {
        let resources = default_resources();
        assert!(
            resources
                .components()
                .all(|c| !c.as_os_str().to_string_lossy().starts_with('.')),
            "{resources:?}: the Files app does not list dot folders"
        );
        assert!(resources.ends_with(horizon_core::VANILLA_VERSION));
    }

    #[test]
    fn extract_resources_zip_supports_all_three_layouts_and_skips_macos_metadata() {
        let v = horizon_core::VANILLA_VERSION;
        for (label, prefix) in [
            ("root", String::new()),
            ("version", format!("{v}/")),
            ("full", format!("horizon-client/{v}/")),
        ] {
            let scratch = Scratch::new(label);
            let target = scratch.0.join("horizon-client").join(v);
            let zip_path = scratch.0.join("resources.zip");
            let manifest_entry = format!("{prefix}horizon-resources.json");
            let data_entry = format!("{prefix}assets/pack.txt");
            let apple_double = format!("{prefix}._horizon-resources.json");
            write_zip(
                &zip_path,
                &[
                    ("__MACOSX/._horizon-resources.json", b"junk"),
                    (&apple_double, b"junk"),
                    (&manifest_entry, br#"{"version":"26.3"}"#),
                    (&data_entry, b"ok"),
                ],
            );

            assert_eq!(extract_resources_zip_in(&scratch.0, &target), Ok(true));
            assert_eq!(
                std::fs::read_to_string(target.join("horizon-resources.json")).unwrap(),
                r#"{"version":"26.3"}"#
            );
            assert_eq!(
                std::fs::read_to_string(target.join("assets/pack.txt")).unwrap(),
                "ok"
            );
            assert!(!target.join("__MACOSX").exists());
            assert!(!target.join("._horizon-resources.json").exists());
            assert!(
                !zip_path.exists(),
                "{label}: consumed zip should be removed"
            );
            // Calling again once resources exist is a clean no-op.
            assert_eq!(extract_resources_zip_in(&scratch.0, &target), Ok(false));
        }
    }

    #[test]
    fn extract_resources_zip_ignores_unrelated_archives() {
        let scratch = Scratch::new("unrelated");
        let target = scratch
            .0
            .join("horizon-client")
            .join(horizon_core::VANILLA_VERSION);
        let zip_path = scratch.0.join("backup.zip");
        write_zip(&zip_path, &[("world/level.dat", b"save")]);

        assert_eq!(extract_resources_zip_in(&scratch.0, &target), Ok(false));
        assert!(zip_path.exists(), "unrelated zip must remain untouched");
        assert!(!target.exists());
    }

    #[test]
    fn extract_resources_zip_rejects_zip_slip_without_extracting() {
        let scratch = Scratch::new("zipslip");
        let target = scratch
            .0
            .join("horizon-client")
            .join(horizon_core::VANILLA_VERSION);
        let zip_path = scratch.0.join("evil.zip");
        write_zip(
            &zip_path,
            &[
                ("horizon-resources.json", b"{}"),
                ("../escaped.txt", b"pwned"),
            ],
        );

        let err = extract_resources_zip_in(&scratch.0, &target).unwrap_err();
        assert!(err.contains("unsafe path"), "{err}");
        assert!(!scratch.0.join("horizon-client/escaped.txt").exists());
        assert!(!target.join("horizon-resources.json").exists());
        assert!(zip_path.exists(), "rejected zip is kept for diagnosis");
    }
}
