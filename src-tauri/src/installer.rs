use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Cursor};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use zip::ZipArchive;

use crate::models::Addon;
use crate::scanner;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

const FLAVOR_TOC_SUFFIXES: &[&str] = &[
    "_mainline",
    "-mainline",
    "_forever",
    "-forever",
    "_vanilla",
    "-vanilla",
    "_classic",
    "-classic",
    "_cata",
    "-cata",
    "_mists",
    "-mists",
    "_wrath",
    "-wrath",
    "_bcc",
    "-bcc",
    "_tbc",
    "-tbc",
];

#[derive(Debug, Clone)]
pub struct InstalledZipResult {
    pub folders: Vec<String>,
    pub interface_versions: Vec<String>,
    pub toc_title: Option<String>,
    pub fingerprint: Option<String>,
}

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(parent: &Path, prefix: &str) -> Result<Self, String> {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir_name = format!(".{}_{}_{}", prefix, std::process::id(), seq);
        let path = parent.join(dir_name);
        fs::create_dir_all(&path)
            .map_err(|e| format!("Failed to create temporary directory {}: {}", path.display(), e))?;
        Ok(Self { path })
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        if self.path.exists() {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

pub async fn install_or_update_addon(
    client: &reqwest::Client,
    addon: &mut Addon,
    wow_path: &str,
    github_token: Option<&str>,
    game_flavor: Option<&str>,
) -> Result<(), String> {
    let download_url = addon
        .download_url
        .as_ref()
        .ok_or_else(|| "No download URL available for this addon".to_string())?;

    let addons_dir = get_interface_addons_dir(wow_path)?;

    // Download the zip bytes using shared HTTP client
    let mut req = client.get(download_url);

    if addon.source == "github" {
        if let Some(token) = github_token {
            if !token.trim().is_empty() {
                req = req.header("Authorization", format!("Bearer {}", token.trim()));
            }
        }
    }

    let res = req
        .send()
        .await
        .map_err(|e| format!("Failed to download addon: {}", e))?;

    if !res.status().is_success() {
        return Err(format!("Download failed with HTTP {}", res.status()));
    }

    let bytes = res
        .bytes()
        .await
        .map_err(|e| format!("Failed to read addon archive: {}", e))?;

    let result =
        extract_and_install_zip_bytes(&bytes, &addons_dir, &addon.folders, game_flavor)?;

    addon.folders = result.folders;
    if !result.interface_versions.is_empty() {
        addon.interface_versions = Some(result.interface_versions);
    }
    if (addon.name.trim().is_empty() || addon.name == addon.id) && result.toc_title.is_some() {
        addon.name = result.toc_title.unwrap();
    }
    // Keep installed_version aligned with remote release tag / commit SHA so
    // unresolved `@project-version@` in `.toc` never triggers false update loops.
    addon.installed_version = addon.latest_version.clone();
    addon.has_update = false;
    addon.managed = true;
    addon.fingerprint = result.fingerprint;
    addon.last_check_error = None;

    Ok(())
}

/// Transactional, `.toc`-anchored ZIP installer with strict Zip Slip protection (`enclosed_name()`).
/// 1. Extracts all archive entries into a temporary staging directory, rejecting any unsafe path.
/// 2. Locates every directory containing a `.toc` file, normalizing GitHub zipball wrappers and
///    nested paths (`repo-main/Interface/AddOns/MyAddon/`) while ignoring non-addon root junk.
/// 3. Backs up old addon folders, swaps in the staged addon folders, and rolls back on failure.
pub fn extract_and_install_zip_bytes(
    bytes: &[u8],
    addons_dir: &Path,
    existing_folders: &[String],
    game_flavor: Option<&str>,
) -> Result<InstalledZipResult, String> {
    if bytes.is_empty() {
        return Err("Downloaded addon archive is empty.".to_string());
    }

    fs::create_dir_all(addons_dir)
        .map_err(|e| format!("Failed to prepare AddOns directory: {}", e))?;

    let reader = Cursor::new(bytes);
    let mut archive = ZipArchive::new(reader)
        .map_err(|e| format!("Invalid zip archive: {}", e))?;

    // Stage inside addons_dir (same volume => fast atomic rename)
    let staging = TempDirGuard::new(addons_dir, "wow_vault_stage")?;

    // Step 1: Extract every entry into staging with strict Zip Slip enforcement
    for i in 0..archive.len() {
        let mut file = archive
            .by_index(i)
            .map_err(|e| format!("Corrupt zip entry: {}", e))?;

        let enclosed = file.enclosed_name().ok_or_else(|| {
            format!(
                "Unsafe archive path rejected (Zip Slip protection): '{}'",
                file.name()
            )
        })?;

        if enclosed.as_os_str().is_empty() {
            continue;
        }

        let out_path = staging.path.join(&enclosed);

        if file.is_dir() {
            fs::create_dir_all(&out_path)
                .map_err(|e| format!("Failed to create staged dir {}: {}", out_path.display(), e))?;
        } else {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent).map_err(|e| {
                    format!("Failed to create staged parent dir {}: {}", parent.display(), e)
                })?;
            }
            let mut outfile = File::create(&out_path)
                .map_err(|e| format!("Failed to create staged file {}: {}", out_path.display(), e))?;
            io::copy(&mut file, &mut outfile)
                .map_err(|e| format!("Failed to write staged file {}: {}", out_path.display(), e))?;
        }
    }

    // Step 2: Discover all addon folders anchored by `.toc` files
    let discovered = discover_staged_addon_dirs(&staging.path)?;
    if discovered.is_empty() {
        return Err(
            "Archive does not contain any valid WoW addon folder (no .toc file found).".to_string(),
        );
    }

    // Deduplicate target canonical names
    let mut final_staged: Vec<(PathBuf, String)> = Vec::new();
    let mut seen_names: HashSet<String> = HashSet::new();
    for (src_dir, canonical_name) in discovered {
        if seen_names.insert(canonical_name.to_lowercase()) {
            final_staged.push((src_dir, canonical_name));
        }
    }

    // Step 3: Transactional swap with backup & rollback
    let backup = TempDirGuard::new(addons_dir, "wow_vault_backup")?;
    let mut folders_to_backup: Vec<String> = Vec::new();
    let mut backup_seen: HashSet<String> = HashSet::new();

    for f in existing_folders {
        if is_safe_folder_name(f) && backup_seen.insert(f.to_lowercase()) {
            folders_to_backup.push(f.clone());
        }
    }
    for (_, target_name) in &final_staged {
        if is_safe_folder_name(target_name) && backup_seen.insert(target_name.to_lowercase()) {
            folders_to_backup.push(target_name.clone());
        }
    }

    let mut backed_up: Vec<String> = Vec::new();
    for folder in &folders_to_backup {
        let src = addons_dir.join(folder);
        if src.exists() && src.is_dir() {
            let dst = backup.path.join(folder);
            if let Err(e) = move_dir_with_fallback(&src, &dst) {
                // Roll back any already-backed-up folders
                restore_backup(&backup.path, addons_dir, &backed_up);
                return Err(format!(
                    "Failed to back up existing folder '{}' (is WoW open?): {}",
                    folder, e
                ));
            }
            backed_up.push(folder.clone());
        }
    }

    let mut placed: Vec<String> = Vec::new();
    for (staged_dir, canonical_name) in &final_staged {
        let target_dir = addons_dir.join(canonical_name);
        let move_res = if staged_dir == &staging.path {
            // Flat archive where `.toc` was at the archive root: move children into target_dir
            move_dir_children(staged_dir, &target_dir)
        } else {
            move_dir_with_fallback(staged_dir, &target_dir)
        };

        if let Err(e) = move_res {
            // Roll back partially placed folders and restore backed-up folders
            for p in &placed {
                let _ = fs::remove_dir_all(addons_dir.join(p));
            }
            restore_backup(&backup.path, addons_dir, &backed_up);
            return Err(format!(
                "Failed to install addon folder '{}': {}",
                canonical_name, e
            ));
        }
        placed.push(canonical_name.clone());
    }

    placed.sort();
    placed.dedup();

    // Step 4: Read back installed `.toc` metadata (interface versions & title)
    let mut interface_versions: Vec<String> = Vec::new();
    let mut toc_title: Option<String> = None;

    for folder in &placed {
        let folder_path = addons_dir.join(folder);
        if let Some(info) = scanner::parse_addon_dir_for_flavor(&folder_path, folder, game_flavor) {
            if toc_title.is_none() && !info.title.is_empty() {
                toc_title = Some(info.title);
            }
            for iv in info.interface_versions {
                if !interface_versions.contains(&iv) {
                    interface_versions.push(iv);
                }
            }
        }
    }

    let filtered_interfaces =
        scanner::filter_and_prioritize_interfaces(&interface_versions, game_flavor);
    let fingerprint = scanner::compute_addon_fingerprint(addons_dir, &placed, game_flavor);

    Ok(InstalledZipResult {
        folders: placed,
        interface_versions: filtered_interfaces,
        toc_title,
        fingerprint,
    })
}

fn discover_staged_addon_dirs(staging_root: &Path) -> Result<Vec<(PathBuf, String)>, String> {
    let mut results = Vec::new();
    walk_for_toc_dirs(staging_root, staging_root, &mut results)?;
    Ok(results)
}

fn walk_for_toc_dirs(
    dir: &Path,
    staging_root: &Path,
    out: &mut Vec<(PathBuf, String)>,
) -> Result<(), String> {
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("Failed to inspect staged dir {}: {}", dir.display(), e))?;

    let mut toc_stems: Vec<String> = Vec::new();
    let mut subdirs: Vec<PathBuf> = Vec::new();

    for entry in entries.flatten() {
        let path = entry.path();
        let name = match path.file_name().and_then(|n| n.to_str()) {
            Some(n) => n,
            None => continue,
        };

        if path.is_dir() {
            // Skip VCS / OS / CI junk directories
            if name.starts_with('.') || name.eq_ignore_ascii_case("__MACOSX") {
                continue;
            }
            subdirs.push(path);
        } else if path.is_file()
            && path
                .extension()
                .map_or(false, |ext| ext.eq_ignore_ascii_case("toc"))
        {
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                toc_stems.push(stem.to_string());
            }
        }
    }

    if !toc_stems.is_empty() {
        if let Some(canonical) = resolve_canonical_addon_name(dir, staging_root, &toc_stems) {
            out.push((dir.to_path_buf(), canonical));
        }
        // Stop recursing inside an addon folder so embedded `Libs/` `.toc` files aren't hoisted
        return Ok(());
    }

    subdirs.sort();
    for sub in subdirs {
        walk_for_toc_dirs(&sub, staging_root, out)?;
    }

    Ok(())
}

fn strip_flavor_toc_suffix(stem: &str) -> &str {
    let lower = stem.to_lowercase();
    for suffix in FLAVOR_TOC_SUFFIXES {
        if lower.ends_with(suffix) && stem.len() > suffix.len() {
            return &stem[..stem.len() - suffix.len()];
        }
    }
    stem
}

fn resolve_canonical_addon_name(
    dir: &Path,
    staging_root: &Path,
    toc_stems: &[String],
) -> Option<String> {
    let mut base_stems: Vec<String> = toc_stems
        .iter()
        .map(|s| strip_flavor_toc_suffix(s).to_string())
        .filter(|s| is_safe_folder_name(s))
        .collect();

    if base_stems.is_empty() {
        return None;
    }

    // If not the staging root itself, check if the directory name already matches a `.toc` base stem
    if dir != staging_root {
        if let Some(dir_name) = dir.file_name().and_then(|n| n.to_str()) {
            if is_safe_folder_name(dir_name)
                && base_stems.iter().any(|s| s.eq_ignore_ascii_case(dir_name))
            {
                return Some(dir_name.to_string());
            }
        }
    }

    // Prefer an exact unsuffixed `.toc` stem if present, otherwise the shortest base stem
    if let Some(unsuffixed) = toc_stems.iter().find(|s| {
        let stripped = strip_flavor_toc_suffix(s);
        stripped == s.as_str() && is_safe_folder_name(stripped)
    }) {
        return Some(unsuffixed.clone());
    }

    base_stems.sort_by_key(|s| s.len());
    base_stems.into_iter().next()
}

fn is_safe_folder_name(name: &str) -> bool {
    let trimmed = name.trim();
    !trimmed.is_empty()
        && trimmed != "."
        && trimmed != ".."
        && !trimmed.contains('/')
        && !trimmed.contains('\\')
        && !trimmed.contains("..")
}

fn move_dir_with_fallback(src: &Path, dst: &Path) -> Result<(), String> {
    if fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    copy_dir_recursive(src, dst)?;
    fs::remove_dir_all(src)
        .map_err(|e| format!("Failed to clean source dir {}: {}", src.display(), e))?;
    Ok(())
}

fn move_dir_children(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst)
        .map_err(|e| format!("Failed to create target dir {}: {}", dst.display(), e))?;

    let entries = fs::read_dir(src)
        .map_err(|e| format!("Failed to read dir {}: {}", src.display(), e))?;

    for entry in entries.flatten() {
        let path = entry.path();
        let name = match path.file_name().and_then(|n| n.to_str()) {
            Some(n) => n,
            None => continue,
        };
        if name.starts_with('.') || name.eq_ignore_ascii_case("__MACOSX") {
            continue;
        }
        let target = dst.join(name);
        if path.is_dir() {
            move_dir_with_fallback(&path, &target)?;
        } else if fs::rename(&path, &target).is_err() {
            fs::copy(&path, &target)
                .map_err(|e| format!("Failed to copy {}: {}", path.display(), e))?;
            let _ = fs::remove_file(&path);
        }
    }

    Ok(())
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst)
        .map_err(|e| format!("Failed to create dir {}: {}", dst.display(), e))?;
    let entries = fs::read_dir(src)
        .map_err(|e| format!("Failed to read dir {}: {}", src.display(), e))?;
    for entry in entries.flatten() {
        let path = entry.path();
        let target = dst.join(entry.file_name());
        if path.is_dir() {
            copy_dir_recursive(&path, &target)?;
        } else {
            fs::copy(&path, &target)
                .map_err(|e| format!("Failed to copy file {}: {}", path.display(), e))?;
        }
    }
    Ok(())
}

fn restore_backup(backup_root: &Path, addons_dir: &Path, backed_up: &[String]) {
    for folder in backed_up {
        let src = backup_root.join(folder);
        let dst = addons_dir.join(folder);
        if src.exists() {
            let _ = fs::remove_dir_all(&dst);
            let _ = move_dir_with_fallback(&src, &dst);
        }
    }
}

pub fn delete_addon_files(addon: &Addon, wow_path: &str) -> Result<(), String> {
    let addons_dir = get_interface_addons_dir(wow_path)?;

    for folder in &addon.folders {
        let clean_folder = folder.trim().replace('\\', "/");
        if !is_safe_folder_name(&clean_folder) {
            continue;
        }

        let target = addons_dir.join(&clean_folder);
        if target.exists()
            && target.is_dir()
            && target != addons_dir
            && target.starts_with(&addons_dir)
        {
            fs::remove_dir_all(&target)
                .map_err(|e| format!("Failed to delete folder {}: {}", target.display(), e))?;
        }
    }

    Ok(())
}

fn get_interface_addons_dir(wow_path: &str) -> Result<PathBuf, String> {
    if wow_path.trim().is_empty() {
        return Err(
            "WoW directory is not configured. Please select your WoW path in Settings.".to_string(),
        );
    }

    let p = Path::new(wow_path.trim());
    if !p.exists() {
        return Err(format!("The path '{}' does not exist.", wow_path));
    }

    let addons_dir = if p.ends_with("AddOns") {
        p.to_path_buf()
    } else if p.join("Interface").join("AddOns").exists() {
        p.join("Interface").join("AddOns")
    } else {
        let target = p.join("Interface").join("AddOns");
        let _ = fs::create_dir_all(&target);
        target
    };

    Ok(addons_dir)
}
