use ramdisk::config::Config;
use std::sync::mpsc::Sender;
use std::{
    fs,
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    pub label: &'static str,
    pub path: String,
    pub size: String,
    bytes: u64,
    measuring: bool,
    incomplete: bool,
    pub mbx: bool,
}

struct Candidate {
    label: &'static str,
    path: PathBuf,
    mbx: bool,
}

pub fn scan(tx: Sender<Profile>, config: Config) {
    let local_app_data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let user_profile = std::env::var_os("USERPROFILE").map(PathBuf::from);
    let app_data = std::env::var_os("APPDATA").map(PathBuf::from);
    scan_candidates_with_config(
        candidates(
            local_app_data.as_deref(),
            user_profile.as_deref(),
            app_data.as_deref(),
        ),
        &config,
        tx,
    );
}

fn candidates(
    local_app_data: Option<&Path>,
    user_profile: Option<&Path>,
    app_data: Option<&Path>,
) -> Vec<Candidate> {
    let mut candidates = Vec::new();

    if let Some(root) = local_app_data {
        let mbx = root.join("mbx");
        candidates.push(Candidate {
            label: "MBX targets",
            path: mbx.join("targets"),
            mbx: true,
        });
        candidates.push(Candidate {
            label: "MBX incremental",
            path: mbx.join("incremental"),
            mbx: true,
        });
        candidates.push(Candidate {
            label: "npm-cache",
            path: root.join("npm-cache"),
            mbx: false,
        });

        let helium = root
            .join("imput")
            .join("Helium")
            .join("User Data")
            .join("Default");
        for (label, folder) in [
            ("Helium Cache", "Cache"),
            ("Helium Code Cache", "Code Cache"),
            ("Helium GPUCache", "GPUCache"),
        ] {
            candidates.push(Candidate {
                label,
                path: helium.join(folder),
                mbx: false,
            });
        }
    }

    if let Some(root) = user_profile {
        candidates.push(Candidate {
            label: "OpenCode npm",
            path: root.join(".cache").join("opencode").join("npm"),
            mbx: false,
        });
    }

    if let Some(root) = app_data {
        let code = root.join("Code");
        candidates.push(Candidate {
            label: "VS Code Cache",
            path: code.join("Cache"),
            mbx: false,
        });
        candidates.push(Candidate {
            label: "VS Code CachedData",
            path: code.join("CachedData"),
            mbx: false,
        });
    }

    for (root, entries) in [
        (
            local_app_data,
            &[
                ("Helium ShaderCache", r"imput\Helium\User Data\ShaderCache"),
                ("NVIDIA DXCache", r"NVIDIA\DXCache"),
                ("NVIDIA GLCache", r"NVIDIA\GLCache"),
                ("DirectX Shader Cache", "D3DSCache"),
                ("uv cache", r"uv\cache"),
            ][..],
        ),
        (
            user_profile,
            &[(
                "NVIDIA DXCache (LocalLow)",
                r"AppData\LocalLow\NVIDIA\DXCache",
            )][..],
        ),
        (
            app_data,
            &[
                ("OpenCode Desktop Cache", r"ai.opencode.desktop\Cache"),
                (
                    "OpenCode Desktop Code Cache",
                    r"ai.opencode.desktop\Code Cache",
                ),
                ("OpenCode Desktop GPUCache", r"ai.opencode.desktop\GPUCache"),
                (
                    "OpenCode Desktop ShaderCache",
                    r"ai.opencode.desktop\ShaderCache",
                ),
                (
                    "Messenger Next Cache",
                    r"messenger-next\EBWebView\Default\Cache",
                ),
                (
                    "Messenger Next Code Cache",
                    r"messenger-next\EBWebView\Default\Code Cache",
                ),
                (
                    "Messenger Next GPUCache",
                    r"messenger-next\EBWebView\Default\GPUCache",
                ),
                (
                    "Messenger Next GPUPersistentCache",
                    r"messenger-next\EBWebView\GPUPersistentCache",
                ),
                ("VS Code Code Cache", r"Code\Code Cache"),
                ("VS Code GPUCache", r"Code\GPUCache"),
            ][..],
        ),
    ] {
        if let Some(root) = root {
            candidates.extend(entries.iter().map(|&(label, path)| Candidate {
                label,
                path: root.join(path),
                mbx: false,
            }));
        }
    }

    candidates
}

#[cfg(test)]
fn scan_candidates(candidates: Vec<Candidate>, tx: Sender<Profile>) {
    scan_candidates_with_config(candidates, &Config::default(), tx);
}

fn measurement_root(path: &Path, config: &Config) -> Option<PathBuf> {
    if is_safe_directory(path) {
        return Some(path.to_path_buf());
    }
    // An active redirect replaces the source with a junction. Measure its regular
    // RAM folder, but only after verifying the junction is RAMDisk's own target.
    let target = crate::redirects::active_target(config, path.to_str()?).ok()??;
    let target = PathBuf::from(target);
    is_safe_directory(&target).then_some(target)
}

fn scan_candidates_with_config(candidates: Vec<Candidate>, config: &Config, tx: Sender<Profile>) {
    let mut detected = Vec::new();
    for candidate in candidates {
        let Some(root) = measurement_root(&candidate.path, config) else {
            continue;
        };

        let profile = Profile {
            label: candidate.label,
            path: candidate.path.to_string_lossy().into_owned(),
            size: "Calculating...".to_owned(),
            bytes: 0,
            measuring: true,
            incomplete: false,
            mbx: candidate.mbx,
        };
        if tx.send(profile.clone()).is_err() {
            return;
        }
        detected.push((root, profile));
    }

    for (root, profile) in detected {
        let Some((bytes, incomplete)) = directory_size(&root, &profile, &tx) else {
            return;
        };
        let size = format_size(bytes);
        let mut complete = profile;
        complete.bytes = bytes;
        complete.measuring = false;
        complete.incomplete = incomplete;
        complete.size = if incomplete { format!("~{size}") } else { size };
        if tx.send(complete).is_err() {
            return;
        }
    }
}

fn directory_size(root: &Path, profile: &Profile, tx: &Sender<Profile>) -> Option<(u64, bool)> {
    const UPDATE_EVERY_ENTRIES: usize = 128;

    let mut directories = vec![root.to_path_buf()];
    let mut bytes = 0u64;
    let mut entries_seen = 0usize;
    let mut incomplete = false;

    while let Some(directory) = directories.pop() {
        if !is_safe_directory(&directory) {
            incomplete = true;
            continue;
        }
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(_) => {
                incomplete = true;
                continue;
            }
        };

        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => {
                    incomplete = true;
                    continue;
                }
            };
            entries_seen += 1;
            if entries_seen % UPDATE_EVERY_ENTRIES == 0 {
                let mut update = profile.clone();
                update.bytes = bytes;
                update.size = format_size(bytes);
                if tx.send(update).is_err() {
                    return None;
                }
            }

            let metadata = match entry.metadata() {
                Ok(metadata) => metadata,
                Err(_) => {
                    incomplete = true;
                    continue;
                }
            };
            if is_reparse_point(&metadata) {
                incomplete = true;
                continue;
            }
            if metadata.is_dir() {
                directories.push(entry.path());
            } else if metadata.is_file() {
                bytes = bytes.saturating_add(metadata.len());
            }
        }
    }

    Some((bytes, incomplete))
}

fn is_safe_directory(path: &Path) -> bool {
    if !path.is_absolute()
        || path
            .components()
            .any(|component| matches!(component, Component::ParentDir))
    {
        return false;
    }

    let mut ancestors = Vec::new();
    let mut current = Some(path);
    while let Some(part) = current {
        ancestors.push(part);
        current = part.parent();
    }

    for part in ancestors.into_iter().rev() {
        let metadata = match fs::symlink_metadata(part) {
            Ok(metadata) => metadata,
            Err(_) => return false,
        };
        if !metadata.is_dir() || is_reparse_point(&metadata) {
            return false;
        }
    }
    true
}

fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }

    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }

    #[cfg(not(windows))]
    {
        false
    }
}

pub fn selection_summary(profiles: &[Profile], selected: &[String]) -> String {
    let mut count = 0;
    let mut bytes = 0u64;
    let mut measuring = false;
    let mut incomplete = false;
    for profile in profiles {
        if selected
            .iter()
            .any(|path| path.eq_ignore_ascii_case(&profile.path))
        {
            count += 1;
            bytes = bytes.saturating_add(profile.bytes);
            measuring |= profile.measuring;
            incomplete |= profile.incomplete;
        }
    }
    let size = format_size(bytes);
    if measuring {
        format!("Selected: {count} · {size} so far (calculating...)")
    } else if incomplete {
        format!("Selected: {count} · ~{size} (partial)")
    } else {
        format!("Selected: {count} · {size}")
    }
}

fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 7] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }

    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::mpsc;

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "ramdisk-profiles-{label}-{}-{}",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        path
    }

    #[test]
    #[ignore = "requires all 25 cache folders, including active RAM disk redirects"]
    fn live_scan_lists_active_redirected_profiles() {
        let config = crate::settings::load().unwrap();
        let (tx, rx) = mpsc::channel();
        let worker = std::thread::spawn(move || scan(tx, config));
        let pending: Vec<_> = rx.into_iter().take(25).collect();
        for profile in &pending {
            assert_eq!(profile.size, "Calculating...");
        }
        let paths: std::collections::BTreeSet<_> = pending
            .iter()
            .map(|profile| profile.path.to_ascii_lowercase())
            .collect();
        assert_eq!(paths.len(), 25);
        worker.join().unwrap();
    }

    #[test]
    fn candidates_use_expected_user_roots() {
        let local = Path::new("C:\\Users\\test\\AppData\\Local");
        let user = Path::new("C:\\Users\\test");
        let roaming = Path::new("C:\\Users\\test\\AppData\\Roaming");
        let candidates = candidates(Some(local), Some(user), Some(roaming));

        assert_eq!(candidates.len(), 25);
        let paths: std::collections::BTreeSet<_> = candidates.iter().map(|c| &c.path).collect();
        assert_eq!(paths.len(), 25);
        assert!(paths.contains(&local.join(r"imput\Helium\User Data\ShaderCache")));
        assert!(paths.contains(&user.join(r"AppData\LocalLow\NVIDIA\DXCache")));
        assert!(paths.contains(&roaming.join(r"messenger-next\EBWebView\GPUPersistentCache")));
        assert_eq!(candidates[0].path, local.join("mbx").join("targets"));
        assert_eq!(candidates[1].path, local.join("mbx").join("incremental"));
        assert!(candidates[0].mbx && candidates[1].mbx);
        assert_eq!(candidates[2].path, local.join("npm-cache"));
        let helium = local
            .join("imput")
            .join("Helium")
            .join("User Data")
            .join("Default");
        assert_eq!(candidates[3].path, helium.join("Cache"));
        assert_eq!(candidates[4].path, helium.join("Code Cache"));
        assert_eq!(candidates[5].path, helium.join("GPUCache"));
        assert!(candidates[2..6].iter().all(|candidate| !candidate.mbx));
        assert_eq!(
            candidates[6].path,
            user.join(".cache").join("opencode").join("npm")
        );
        assert_eq!(candidates[7].path, roaming.join("Code").join("Cache"));
        assert_eq!(candidates[8].path, roaming.join("Code").join("CachedData"));
    }

    #[test]
    fn scan_sends_pending_then_readable_size() {
        let root = temp_dir("size");
        fs::write(root.join("cache.bin"), vec![0; 1536]).unwrap();
        let (tx, rx) = mpsc::channel();

        scan_candidates(
            vec![Candidate {
                label: "Test cache",
                path: root.clone(),
                mbx: false,
            }],
            tx,
        );

        let updates: Vec<_> = rx.into_iter().collect();
        assert_eq!(updates.len(), 2);
        assert_eq!(updates[0].size, "Calculating...");
        assert_eq!(updates[1].size, "1.5 KiB");
        assert_eq!(updates[0].path.as_str(), root.to_string_lossy().as_ref());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn scan_sends_all_pending_profiles_before_size_updates() {
        let root = temp_dir("event-order");
        let first = root.join("first");
        let second = root.join("second");
        fs::create_dir(&first).unwrap();
        fs::create_dir(&second).unwrap();
        fs::write(first.join("cache.bin"), b"first").unwrap();
        fs::write(second.join("cache.bin"), b"second").unwrap();
        let (tx, rx) = mpsc::channel();

        scan_candidates(
            vec![
                Candidate {
                    label: "First",
                    path: first,
                    mbx: false,
                },
                Candidate {
                    label: "Second",
                    path: second,
                    mbx: false,
                },
            ],
            tx,
        );

        let updates: Vec<_> = rx.into_iter().collect();
        assert_eq!(updates.len(), 4);
        assert_eq!(updates[0].label, "First");
        assert_eq!(updates[0].size, "Calculating...");
        assert_eq!(updates[1].label, "Second");
        assert_eq!(updates[1].size, "Calculating...");
        assert_eq!(updates[2].label, "First");
        assert_eq!(updates[2].size, "5 B");
        assert_eq!(updates[3].label, "Second");
        assert_eq!(updates[3].size, "6 B");
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn scan_does_not_follow_directory_symlinks() {
        let root = temp_dir("symlink-root");
        let outside = temp_dir("symlink-outside");
        fs::write(root.join("inside.bin"), b"ok").unwrap();
        fs::write(outside.join("outside.bin"), vec![0; 4096]).unwrap();

        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&outside, root.join("linked"));
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(&outside, root.join("linked"));

        if linked.is_err() {
            fs::remove_dir_all(root).unwrap();
            fs::remove_dir_all(outside).unwrap();
            return;
        }

        let (tx, rx) = mpsc::channel();
        scan_candidates(
            vec![Candidate {
                label: "Test cache",
                path: root.clone(),
                mbx: false,
            }],
            tx,
        );
        let updates: Vec<_> = rx.into_iter().collect();
        assert_eq!(updates.last().unwrap().size, "~2 B");
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(outside).unwrap();
    }

    #[test]
    fn scan_stops_when_receiver_is_gone() {
        let root = temp_dir("closed-channel");
        File::create(root.join("cache.bin")).unwrap();
        let (tx, rx) = mpsc::channel();
        drop(rx);

        scan_candidates(
            vec![Candidate {
                label: "Test cache",
                path: root.clone(),
                mbx: false,
            }],
            tx,
        );

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn selection_counts_only_checked_profiles_and_sums_before_rounding() {
        let mut a = Profile {
            label: "A",
            path: "A".into(),
            size: "512 B".into(),
            mbx: false,
            bytes: 512,
            measuring: false,
            incomplete: false,
        };
        let b = Profile {
            path: "B".into(),
            ..a.clone()
        };
        let selected = vec!["a".into(), "B".into(), "manual".into()];
        assert_eq!(
            selection_summary(&[a.clone(), b], &selected),
            "Selected: 2 · 1.0 KiB"
        );
        assert_eq!(selection_summary(&[a.clone()], &[]), "Selected: 0 · 0 B");
        a.measuring = true;
        assert!(selection_summary(&[a.clone()], &selected).contains("calculating"));
        a.measuring = false;
        a.incomplete = true;
        assert!(selection_summary(&[a], &selected).contains("partial"));
    }

    #[test]
    fn format_size_uses_binary_units() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(1024), "1.0 KiB");
    }
}
