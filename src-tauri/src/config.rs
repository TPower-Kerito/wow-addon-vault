use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::models::{Addon, FlavorInfo, GitHubEtagEntry, Settings};

pub struct FlavorDef {
    pub id: &'static str,
    pub label: &'static str,
    pub folder_name: &'static str,
    pub version_hint: &'static str,
}

pub const FLAVORS: &[FlavorDef] = &[
    FlavorDef {
        id: "retail",
        label: "Retail",
        folder_name: "_retail_",
        version_hint: "11.x / 12.x",
    },
    FlavorDef {
        id: "forever",
        label: "WoW Forever",
        folder_name: "_forever_",
        version_hint: "1.60.x (160xx)",
    },
    FlavorDef {
        id: "classic_era",
        label: "Classic Era",
        folder_name: "_classic_era_",
        version_hint: "1.15.x (115xx)",
    },
    FlavorDef {
        id: "classic",
        label: "Classic Progression",
        folder_name: "_classic_",
        version_hint: "4.4.x / 5.5.x",
    },
];

pub fn normalize_flavor_id(raw: Option<&str>) -> &'static str {
    match raw.unwrap_or("retail").trim().to_lowercase().as_str() {
        "forever" | "_forever_" => "forever",
        "classic_era" | "classic-era" | "era" | "vanilla" | "_classic_era_" => "classic_era",
        "classic" | "_classic_" | "cata" | "mists" | "mop" => "classic",
        _ => "retail",
    }
}

pub fn flavor_def(flavor: &str) -> &'static FlavorDef {
    let norm = normalize_flavor_id(Some(flavor));
    FLAVORS
        .iter()
        .find(|f| f.id == norm)
        .unwrap_or(&FLAVORS[0])
}

pub fn flavor_label(flavor: Option<&str>) -> &'static str {
    flavor_def(normalize_flavor_id(flavor)).label
}

pub fn get_app_dir() -> PathBuf {
    let dir = dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("WoWAddonVault");
    let _ = fs::create_dir_all(&dir);
    dir
}

/// Given any user-selected path (root `World of Warcraft`, flavor folder `_retail_`, or `Interface/AddOns`),
/// derives `(wow_root_path, Option<(matched_flavor_id, flavor_dir)>)`.
pub fn derive_wow_root_and_flavor(path_str: &str) -> (Option<String>, Option<(&'static str, String)>) {
    let trimmed = path_str.trim();
    if trimmed.is_empty() {
        return (None, None);
    }

    let mut p = PathBuf::from(trimmed);

    // If user pointed directly at Interface/AddOns, step up to the flavor directory
    if p.file_name()
        .and_then(|n| n.to_str())
        .map_or(false, |n| n.eq_ignore_ascii_case("AddOns"))
    {
        if let Some(interface_dir) = p.parent() {
            if interface_dir
                .file_name()
                .and_then(|n| n.to_str())
                .map_or(false, |n| n.eq_ignore_ascii_case("Interface"))
            {
                if let Some(flavor_dir) = interface_dir.parent() {
                    p = flavor_dir.to_path_buf();
                }
            }
        }
    }

    if let Some(last) = p.file_name().and_then(|n| n.to_str()) {
        for def in FLAVORS {
            if last.eq_ignore_ascii_case(def.folder_name) {
                let root = p.parent().map(|par| par.to_string_lossy().to_string());
                return (root, Some((def.id, p.to_string_lossy().to_string())));
            }
        }
    }

    (Some(p.to_string_lossy().to_string()), None)
}

/// Normalizes `Settings` (derives `wow_root_path` from `wow_path` if needed and keeps active `wow_path` in sync).
pub fn normalize_settings(settings: &mut Settings) {
    let active_flavor = normalize_flavor_id(settings.game_flavor.as_deref()).to_string();
    settings.game_flavor = Some(active_flavor.clone());

    // If wow_root_path is missing but legacy wow_path is set, derive root (and flavor override if custom)
    let has_root = settings
        .wow_root_path
        .as_deref()
        .map_or(false, |s| !s.trim().is_empty());

    if !has_root && !settings.wow_path.trim().is_empty() {
        let (derived_root, matched_flavor) = derive_wow_root_and_flavor(&settings.wow_path);
        if let Some(root) = derived_root {
            settings.wow_root_path = Some(root);
        }
        if matched_flavor.is_none() {
            // Custom non-standard folder name: preserve as override for active flavor
            settings
                .flavor_paths
                .entry(active_flavor.clone())
                .or_insert_with(|| settings.wow_path.trim().to_string());
        }
    } else if let Some(root_str) = settings.wow_root_path.clone() {
        // If user pasted a flavor folder into wow_root_path, normalize it to the parent root
        let (derived_root, _) = derive_wow_root_and_flavor(&root_str);
        if let Some(clean_root) = derived_root {
            settings.wow_root_path = Some(clean_root);
        }
    }

    // Clean empty override entries
    settings.flavor_paths.retain(|_, v| !v.trim().is_empty());

    // Keep legacy `wow_path` synced with the active flavor's resolved path
    if let Some(resolved) = resolve_flavor_path(settings, &active_flavor) {
        settings.wow_path = resolved;
    } else if let Some(root) = &settings.wow_root_path {
        if !root.trim().is_empty() {
            let def = flavor_def(&active_flavor);
            settings.wow_path = Path::new(root)
                .join(def.folder_name)
                .to_string_lossy()
                .to_string();
        }
    }
}

/// Resolves the directory for a given flavor (`_retail_`, `_forever_`, `_classic_era_`, `_classic_`).
pub fn resolve_flavor_path(settings: &Settings, flavor: &str) -> Option<String> {
    let norm = normalize_flavor_id(Some(flavor));
    let def = flavor_def(norm);

    // 1. Explicit per-flavor override takes priority
    if let Some(override_path) = settings.flavor_paths.get(norm) {
        let trimmed = override_path.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }

    // 2. Derive from `wow_root_path`
    if let Some(root) = settings.wow_root_path.as_deref() {
        let trimmed = root.trim();
        if !trimmed.is_empty() {
            let candidate = Path::new(trimmed).join(def.folder_name);
            if candidate.exists() {
                return Some(candidate.to_string_lossy().to_string());
            }
        }
    }

    // 3. Fallback: derive from legacy `wow_path`
    if !settings.wow_path.trim().is_empty() {
        let (derived_root, matched) = derive_wow_root_and_flavor(&settings.wow_path);
        if let Some(root) = derived_root {
            let candidate = Path::new(&root).join(def.folder_name);
            if candidate.exists() {
                return Some(candidate.to_string_lossy().to_string());
            }
        }
        if let Some((matched_id, matched_dir)) = matched {
            if matched_id == norm {
                return Some(matched_dir);
            }
        }
    }

    None
}

/// Returns the active flavor's resolved WoW directory (or empty string if unconfigured).
pub fn resolve_active_wow_path(settings: &Settings) -> String {
    let active = normalize_flavor_id(settings.game_flavor.as_deref());
    resolve_flavor_path(settings, active).unwrap_or_default()
}

/// Detects all 4 WoW flavors and their resolved paths/existence under `settings`.
pub fn detect_flavors(settings: &Settings) -> Vec<FlavorInfo> {
    FLAVORS
        .iter()
        .map(|def| {
            let is_override = settings
                .flavor_paths
                .get(def.id)
                .map_or(false, |v| !v.trim().is_empty());
            let resolved = resolve_flavor_path(settings, def.id);
            let detected = resolved
                .as_deref()
                .map(|p| Path::new(p).exists())
                .unwrap_or(false);
            let addons_path = resolved.as_deref().map(|p| {
                let pb = Path::new(p);
                if pb.ends_with("AddOns") {
                    pb.to_string_lossy().to_string()
                } else {
                    pb.join("Interface")
                        .join("AddOns")
                        .to_string_lossy()
                        .to_string()
                }
            });

            FlavorInfo {
                id: def.id.to_string(),
                label: def.label.to_string(),
                folder_name: def.folder_name.to_string(),
                version_hint: def.version_hint.to_string(),
                resolved_path: resolved,
                addons_path,
                detected,
                is_override,
            }
        })
        .collect()
}

pub fn vault_file_for_flavor(app_dir: &Path, flavor: &str) -> PathBuf {
    let norm = normalize_flavor_id(Some(flavor));
    app_dir.join(format!("addons_{}.json", norm))
}

/// Idempotent one-time migration from legacy `addons.json` + `wow_path` to per-flavor vaults & `wow_root_path`.
pub fn migrate_legacy_storage_in(app_dir: &Path, settings: &mut Settings) -> bool {
    let mut migrated = false;

    let legacy_flavor_from_path = derive_wow_root_and_flavor(&settings.wow_path)
        .1
        .map(|(fid, _)| fid);
    let target_flavor = legacy_flavor_from_path
        .unwrap_or_else(|| normalize_flavor_id(settings.game_flavor.as_deref()));

    let prev_root = settings.wow_root_path.clone();
    let prev_flavor = settings.game_flavor.clone();
    normalize_settings(settings);
    if settings.wow_root_path != prev_root || settings.game_flavor != prev_flavor {
        migrated = true;
    }

    let legacy_addons_file = app_dir.join("addons.json");
    if legacy_addons_file.exists() {
        let target_vault = vault_file_for_flavor(app_dir, target_flavor);
        if !target_vault.exists() {
            if let Ok(content) = fs::read_to_string(&legacy_addons_file) {
                if let Ok(addons) = serde_json::from_str::<Vec<Addon>>(&content) {
                    if atomic_write_json(&target_vault, &addons).is_ok() {
                        let backup = app_dir.join("addons.json.legacy_backup");
                        let _ = fs::rename(&legacy_addons_file, &backup);
                        migrated = true;
                    }
                }
            }
        }
    }

    migrated
}

pub fn load_settings_in(app_dir: &Path) -> Settings {
    let file = app_dir.join("settings.json");
    let mut settings = if let Ok(content) = fs::read_to_string(&file) {
        serde_json::from_str::<Settings>(&content).unwrap_or_default()
    } else {
        let mut default_settings = Settings::default();
        if let Some(root) = auto_detect_wow_root() {
            default_settings.wow_root_path = Some(root);
        }
        default_settings
    };

    if migrate_legacy_storage_in(app_dir, &mut settings) && file.exists() {
        let _ = atomic_write_json(&file, &settings);
    }

    settings
}

pub fn load_settings() -> Settings {
    load_settings_in(&get_app_dir())
}

fn atomic_write_json<T: serde::Serialize + ?Sized>(
    target_file: &Path,
    value: &T,
) -> Result<(), String> {
    let parent = target_file
        .parent()
        .ok_or_else(|| "Invalid target path".to_string())?;
    let _ = fs::create_dir_all(parent);

    let data = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    let tmp_file = target_file.with_extension("tmp");

    fs::write(&tmp_file, &data).map_err(|e| format!("Failed to write tmp file: {}", e))?;

    #[cfg(target_os = "windows")]
    {
        if target_file.exists() {
            let _ = fs::remove_file(target_file);
        }
    }

    fs::rename(&tmp_file, target_file)
        .map_err(|e| format!("Failed to save atomic file {}: {}", target_file.display(), e))?;

    Ok(())
}

pub fn save_settings_in(app_dir: &Path, settings: &Settings) -> Result<Settings, String> {
    let mut normalized = settings.clone();
    normalize_settings(&mut normalized);
    let file = app_dir.join("settings.json");
    atomic_write_json(&file, &normalized)?;
    Ok(normalized)
}

pub fn save_settings(settings: &Settings) -> Result<Settings, String> {
    save_settings_in(&get_app_dir(), settings)
}

pub fn load_addons_for_flavor_in(app_dir: &Path, flavor: &str) -> Vec<Addon> {
    let file = vault_file_for_flavor(app_dir, flavor);
    if let Ok(content) = fs::read_to_string(&file) {
        if let Ok(mut addons) = serde_json::from_str::<Vec<Addon>>(&content) {
            // One-time backfill for vaults saved before the `managed` field existed:
            // preserve tracking for known remote sources while keeping `local` addons unmanaged.
            if !content.contains("\"managed\"") && !addons.is_empty() {
                for a in &mut addons {
                    a.managed = a.source != "local";
                }
            }
            return addons;
        }
    }
    Vec::new()
}

pub fn save_addons_for_flavor_in(
    app_dir: &Path,
    flavor: &str,
    addons: &[Addon],
) -> Result<(), String> {
    let file = vault_file_for_flavor(app_dir, flavor);
    atomic_write_json(&file, addons)
}

pub fn load_addons_for_flavor(flavor: &str) -> Vec<Addon> {
    load_addons_for_flavor_in(&get_app_dir(), flavor)
}

pub fn save_addons_for_flavor(flavor: &str, addons: &[Addon]) -> Result<(), String> {
    save_addons_for_flavor_in(&get_app_dir(), flavor, addons)
}

pub fn load_github_etag_cache_from(file: &Path) -> HashMap<String, GitHubEtagEntry> {
    if let Ok(content) = fs::read_to_string(file) {
        if let Ok(map) = serde_json::from_str::<HashMap<String, GitHubEtagEntry>>(&content) {
            return map;
        }
    }
    HashMap::new()
}

pub fn save_github_etag_cache_to(
    file: &Path,
    cache: &HashMap<String, GitHubEtagEntry>,
) -> Result<(), String> {
    let parent = file
        .parent()
        .ok_or_else(|| "Invalid cache path".to_string())?;
    let _ = fs::create_dir_all(parent);

    let data = serde_json::to_string(cache).map_err(|e| e.to_string())?;
    let tmp_file = file.with_extension("tmp");
    fs::write(&tmp_file, &data).map_err(|e| format!("Failed to write ETag tmp file: {}", e))?;

    #[cfg(target_os = "windows")]
    {
        if file.exists() {
            let _ = fs::remove_file(file);
        }
    }

    fs::rename(&tmp_file, file)
        .map_err(|e| format!("Failed to save ETag cache {}: {}", file.display(), e))?;
    Ok(())
}

pub fn load_github_etag_cache() -> HashMap<String, GitHubEtagEntry> {
    let file = get_app_dir().join("github_etag_cache.json");
    load_github_etag_cache_from(&file)
}

pub fn save_github_etag_cache(cache: &HashMap<String, GitHubEtagEntry>) -> Result<(), String> {
    let file = get_app_dir().join("github_etag_cache.json");
    save_github_etag_cache_to(&file, cache)
}

pub fn auto_detect_wow_root() -> Option<String> {
    let candidates = [
        r"C:\Program Files (x86)\World of Warcraft",
        r"C:\Program Files\World of Warcraft",
        r"D:\World of Warcraft",
        r"D:\Games\World of Warcraft",
        r"E:\World of Warcraft",
        r"E:\Games\World of Warcraft",
        r"F:\World of Warcraft",
        r"F:\Games\World of Warcraft",
    ];

    for path_str in candidates {
        let p = Path::new(path_str);
        if p.exists()
            && FLAVORS
                .iter()
                .any(|f| p.join(f.folder_name).exists())
        {
            return Some(path_str.to_string());
        }
    }

    None
}

pub fn auto_detect_wow_path() -> Option<String> {
    auto_detect_wow_root()
}
