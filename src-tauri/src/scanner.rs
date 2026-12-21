use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::models::{Addon, ScannedAddon};

#[derive(Debug, Clone)]
pub struct RawTocInfo {
    pub folder_name: String,
    pub title: String,
    pub version: String,
    pub author: String,
    pub notes: Option<String>,
    pub wago_id: Option<String>,
    pub curse_id: Option<String>,
    pub wowi_id: Option<String>,
    pub tukui_id: Option<String>,
    pub interface_versions: Vec<String>,
    pub x_part_of: Option<String>,
    pub dependencies: Vec<String>,
}

pub fn scan_addons_folder(wow_path: &str, game_flavor: Option<&str>) -> Result<Vec<ScannedAddon>, String> {
    if wow_path.trim().is_empty() {
        return Err("WoW path is not configured.".to_string());
    }

    let p = Path::new(wow_path.trim());
    let addons_dir: PathBuf = if p.ends_with("AddOns") {
        p.to_path_buf()
    } else if p.join("Interface").join("AddOns").exists() {
        p.join("Interface").join("AddOns")
    } else {
        return Err(format!("Interface/AddOns directory not found in '{}'", wow_path));
    };

    if !addons_dir.exists() {
        return Ok(Vec::new());
    }

    let entries = fs::read_dir(&addons_dir)
        .map_err(|e| format!("Failed to read AddOns directory: {}", e))?;

    let mut raw_list = Vec::new();

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }

        let folder_name = match path.file_name().and_then(|n| n.to_str()) {
            Some(name) => name.to_string(),
            None => continue,
        };

        // Skip Blizzard built-in addons and hidden staging/backup folders
        if folder_name.starts_with("Blizzard_") || folder_name.starts_with('.') {
            continue;
        }

        if let Some(info) = parse_addon_dir_for_flavor(&path, &folder_name, game_flavor) {
            raw_list.push(info);
        }
    }

    let mut grouped = group_submodules(raw_list);
    for item in &mut grouped {
        item.fingerprint = compute_addon_fingerprint(&addons_dir, &item.folders, game_flavor);
    }
    Ok(grouped)
}

/// Strips leading `!` and `_` load-order prefixes (e.g. `!ArchonLogger` -> `ArchonLogger`).
pub fn normalize_folder_prefix(name: &str) -> &str {
    name.trim_start_matches(|c: char| c == '!' || c == '_')
}

fn interface_matches_flavor(num: u32, norm_flavor: &str) -> bool {
    match norm_flavor {
        "forever" => (16000..17000).contains(&num),
        "classic_era" => (11300..12000).contains(&num),
        "classic" => (20000..60000).contains(&num),
        _ => num >= 100000,
    }
}

/// Filters and orders `.toc` `## Interface:` versions for the active `game_flavor`.
/// When at least one interface matches the active flavor, unrelated flavor numbers
/// (such as `16001` on Retail) are excluded and the matching entries are sorted ascending
/// so the highest matching patch is at the end.
pub fn filter_and_prioritize_interfaces(
    versions: &[String],
    game_flavor: Option<&str>,
) -> Vec<String> {
    if versions.is_empty() {
        return Vec::new();
    }
    let norm_flavor = crate::config::normalize_flavor_id(game_flavor);

    let mut matched: Vec<(u32, String)> = Vec::new();
    let mut all_parsed: Vec<(u32, String)> = Vec::new();

    for raw in versions {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let num = trimmed.parse::<u32>().unwrap_or(0);
        if !all_parsed.iter().any(|(_, s)| s == trimmed) {
            all_parsed.push((num, trimmed.to_string()));
        }
        if num > 0 && interface_matches_flavor(num, norm_flavor) {
            if !matched.iter().any(|(_, s)| s == trimmed) {
                matched.push((num, trimmed.to_string()));
            }
        }
    }

    let mut chosen = if !matched.is_empty() {
        matched
    } else {
        all_parsed
    };
    chosen.sort_by_key(|(num, _)| *num);
    chosen.into_iter().map(|(_, s)| s).collect()
}

/// Computes a deterministic CurseForge-style local installation fingerprint (`v1:<hex>`)
/// from the addon's installed folder names, `.toc` metadata, and directory file layout.
pub fn compute_addon_fingerprint(
    addons_dir: &Path,
    folders: &[String],
    game_flavor: Option<&str>,
) -> Option<String> {
    if folders.is_empty() || !addons_dir.exists() {
        return None;
    }

    let mut sorted_folders: Vec<&str> = folders.iter().map(|s| s.as_str()).collect();
    sorted_folders.sort_by_key(|s| s.to_lowercase());
    sorted_folders.dedup();

    // FNV-1a 64-bit hash
    let mut hash: u64 = 0xcbf29ce484222325;
    let feed = |h: &mut u64, bytes: &[u8]| {
        for &b in bytes {
            *h ^= b as u64;
            *h = h.wrapping_mul(0x100000001b3);
        }
    };

    let mut any_exists = false;
    for folder in sorted_folders {
        let dir = addons_dir.join(folder);
        if !dir.is_dir() {
            continue;
        }
        any_exists = true;
        feed(&mut hash, b"DIR:");
        feed(&mut hash, folder.to_lowercase().as_bytes());
        feed(&mut hash, b"\n");

        if let Some(toc_path) = select_toc_file(&dir, folder, game_flavor) {
            if let Ok(bytes) = fs::read(&toc_path) {
                let parsed = parse_toc_content(folder, &bytes);
                feed(&mut hash, b"TOC:");
                feed(&mut hash, parsed.title.as_bytes());
                feed(&mut hash, b"|");
                feed(&mut hash, parsed.version.as_bytes());
                feed(&mut hash, b"|");
                for iv in &parsed.interface_versions {
                    feed(&mut hash, iv.as_bytes());
                    feed(&mut hash, b",");
                }
                if let Some(w) = &parsed.wago_id {
                    feed(&mut hash, b"|wago:");
                    feed(&mut hash, w.as_bytes());
                }
                if let Some(c) = &parsed.curse_id {
                    feed(&mut hash, b"|curse:");
                    feed(&mut hash, c.as_bytes());
                }
                if let Some(wi) = &parsed.wowi_id {
                    feed(&mut hash, b"|wowi:");
                    feed(&mut hash, wi.as_bytes());
                }
                feed(&mut hash, b"\n");
            }
        }

        // Include top-level file names & sizes for fast change detection
        if let Ok(entries) = fs::read_dir(&dir) {
            let mut file_sigs: Vec<(String, u64)> = entries
                .flatten()
                .filter_map(|e| {
                    let meta = e.metadata().ok()?;
                    let name = e.file_name().to_string_lossy().to_lowercase();
                    Some((name, meta.len()))
                })
                .collect();
            file_sigs.sort_by(|a, b| a.0.cmp(&b.0));
            for (fname, fsize) in file_sigs {
                feed(&mut hash, fname.as_bytes());
                feed(&mut hash, b":");
                feed(&mut hash, &fsize.to_le_bytes());
                feed(&mut hash, b";");
            }
        }
    }

    if !any_exists {
        return None;
    }

    Some(format!("v1:{:016x}", hash))
}

pub fn group_submodules(raw_list: Vec<RawTocInfo>) -> Vec<ScannedAddon> {
    let mut info_map: HashMap<String, RawTocInfo> = HashMap::new();
    let mut lower_to_actual: HashMap<String, String> = HashMap::new();
    let mut norm_lower_to_actual: HashMap<String, String> = HashMap::new();
    for item in &raw_list {
        info_map.insert(item.folder_name.clone(), item.clone());
        lower_to_actual.insert(item.folder_name.to_lowercase(), item.folder_name.clone());
        let norm = normalize_folder_prefix(&item.folder_name).to_lowercase();
        // Prefer folders without leading `!`/`_` as the canonical root for a normalized key
        norm_lower_to_actual
            .entry(norm)
            .and_modify(|existing| {
                if existing.starts_with('!') || existing.starts_with('_') {
                    if !item.folder_name.starts_with('!') && !item.folder_name.starts_with('_') {
                        *existing = item.folder_name.clone();
                    }
                }
            })
            .or_insert_with(|| item.folder_name.clone());
    }

    let all_folders: Vec<String> = raw_list.iter().map(|r| r.folder_name.clone()).collect();
    let mut root_to_folders: HashMap<String, Vec<String>> = HashMap::new();
    let mut assigned: HashSet<String> = HashSet::new();

    // 1. Explicit `## X-Part-Of:` grouping (highest accuracy, CurseForge-style)
    for item in &raw_list {
        if let Some(parent_raw) = &item.x_part_of {
            let parent_key = parent_raw.trim().to_lowercase();
            let parent_norm_key = normalize_folder_prefix(parent_raw.trim()).to_lowercase();
            if let Some(actual_parent) = lower_to_actual
                .get(&parent_key)
                .or_else(|| norm_lower_to_actual.get(&parent_norm_key))
            {
                if actual_parent != &item.folder_name {
                    let entry = root_to_folders
                        .entry(actual_parent.clone())
                        .or_insert_with(|| vec![actual_parent.clone()]);
                    if !entry.contains(&item.folder_name) {
                        entry.push(item.folder_name.clone());
                    }
                    assigned.insert(item.folder_name.clone());
                    assigned.insert(actual_parent.clone());
                }
            }
        }
    }

    // 2. Well-known multi-folder suites (prefix-normalized to handle leading `!` / `_`)
    let suites: &[(&str, &[&str], &str)] = &[
        ("DBM-Core", &["DBM-", "DBM_"], "DBM"),
        ("BigWigs", &["BigWigs_"], "BigWigs"),
        ("LittleWigs", &["LittleWigs_"], "LittleWigs"),
        ("RaiderIO", &["RaiderIO_"], "RaiderIO"),
        ("Dominos", &["Dominos_"], "Dominos"),
        ("ElvUI", &["ElvUI_"], "ElvUI"),
        ("Details", &["Details_"], "Details"),
        ("WeakAuras", &["WeakAuras"], "WeakAuras"),
        ("ArchonTooltip", &["Archon"], "Archon"),
        ("GatherMate2", &["GatherMate2_", "GatherMate2Storage_"], "GatherMate2"),
    ];

    for (preferred_root, prefixes, exact) in suites {
        let suite_folders: Vec<String> = all_folders
            .iter()
            .filter(|f| {
                // WeakAurasCompanion is a separate companion app, don't merge it into WeakAuras
                if *preferred_root == "WeakAuras" && f.eq_ignore_ascii_case("WeakAurasCompanion") {
                    return false;
                }
                let norm_f = normalize_folder_prefix(f);
                let matches = norm_f.eq_ignore_ascii_case(exact)
                    || norm_f.eq_ignore_ascii_case(preferred_root)
                    || prefixes.iter().any(|p| {
                        norm_f
                            .to_lowercase()
                            .starts_with(&p.to_lowercase())
                    });
                matches && !assigned.contains(*f)
            })
            .cloned()
            .collect();

        if !suite_folders.is_empty() {
            let root = if let Some(found) = suite_folders
                .iter()
                .find(|f| f.eq_ignore_ascii_case(preferred_root))
            {
                found.clone()
            } else if root_to_folders.contains_key(*preferred_root) {
                (*preferred_root).to_string()
            } else if let Some(non_bang) = suite_folders
                .iter()
                .find(|f| !f.starts_with('!') && !f.starts_with('_'))
            {
                non_bang.clone()
            } else {
                suite_folders[0].clone()
            };

            let entry = root_to_folders.entry(root.clone()).or_default();
            for f in &suite_folders {
                if !entry.contains(f) {
                    entry.push(f.clone());
                }
                assigned.insert(f.clone());
            }
            assigned.insert(root);
        }
    }

    // 3. Remaining folders: group via Dependencies + prefix match or standard submodule suffixes
    let mut remaining: Vec<String> = all_folders
        .iter()
        .filter(|f| !assigned.contains(*f))
        .cloned()
        .collect();
    remaining.sort_by_key(|f| (f.starts_with('!') || f.starts_with('_'), f.len()));

    let standard_suffixes = [
        "_Options",
        "-Options",
        "_Config",
        "-Config",
        "_UI",
        "_Data",
        "_Libraries",
        "_Loader",
        "_Templates",
        "_ModelPaths",
        "_Archive",
        "_Backup",
        "_Debug",
        "DB_US",
        "DB_EU",
        "DB_KR",
        "DB_TW",
        "DB_CN",
        "_DB",
        "Logger",
    ];

    for folder in &remaining {
        if assigned.contains(folder) {
            continue;
        }

        let norm_folder = normalize_folder_prefix(folder);
        let norm_folder_low = norm_folder.to_lowercase();
        let mut parent_found: Option<String> = None;

        // 3a. Check declared Dependencies / RequiredDeps when folder also shares the parent prefix
        if let Some(info) = info_map.get(folder) {
            for dep in &info.dependencies {
                let dep_norm = normalize_folder_prefix(dep).to_lowercase();
                if let Some(actual_dep) = lower_to_actual
                    .get(&dep.to_lowercase())
                    .or_else(|| norm_lower_to_actual.get(&dep_norm))
                {
                    let actual_dep_norm = normalize_folder_prefix(actual_dep).to_lowercase();
                    if actual_dep != folder
                        && (norm_folder_low.starts_with(&format!("{}_", actual_dep_norm))
                            || norm_folder_low.starts_with(&format!("{}-", actual_dep_norm))
                            || norm_folder_low.starts_with(&format!("{}db", actual_dep_norm)))
                    {
                        parent_found = Some(actual_dep.clone());
                        break;
                    }
                }
            }
        }

        // 3b. Check standard submodule suffixes (e.g. Foo_Options -> Foo, !FooLogger -> Foo, FooDB_US -> Foo)
        if parent_found.is_none() {
            for suffix in &standard_suffixes {
                if norm_folder_low.ends_with(&suffix.to_lowercase())
                    && norm_folder.len() > suffix.len()
                {
                    let base = &norm_folder[..norm_folder.len() - suffix.len()];
                    let base_low = base.to_lowercase();
                    if let Some(actual_base) = lower_to_actual
                        .get(&base_low)
                        .or_else(|| norm_lower_to_actual.get(&base_low))
                    {
                        if actual_base != folder {
                            parent_found = Some(actual_base.clone());
                            break;
                        }
                    }
                }
            }
        }

        if let Some(p) = parent_found {
            let entry = root_to_folders
                .entry(p.clone())
                .or_insert_with(|| vec![p.clone()]);
            if !entry.contains(folder) {
                entry.push(folder.clone());
            }
            assigned.insert(folder.clone());
            assigned.insert(p);
        } else {
            root_to_folders
                .entry(folder.clone())
                .or_insert_with(|| vec![folder.clone()]);
            assigned.insert(folder.clone());
        }
    }

    // Build the final clean list
    let mut result = Vec::new();
    for (root, mut folders) in root_to_folders {
        folders.sort();
        folders.dedup();

        if let Some(root_info) = info_map.get(&root) {
            let mut display_title = root_info.title.clone();

            if root == "DBM-Core" || root.starts_with("DBM") {
                display_title = "Deadly Boss Mods (DBM)".to_string();
            } else if root == "BigWigs" {
                display_title = "BigWigs (Boss Timers & Tools)".to_string();
            } else if root == "LittleWigs" {
                display_title = "LittleWigs".to_string();
            } else if root == "RaiderIO" {
                display_title = "Raider.IO".to_string();
            } else if root == "MythicDungeonTools" {
                display_title = "Mythic Dungeon Tools (MDT)".to_string();
            } else if normalize_folder_prefix(&root)
                .to_lowercase()
                .starts_with("archon")
            {
                display_title = "Archon".to_string();
            }

            result.push(ScannedAddon {
                folder_name: root.clone(),
                folders,
                title: display_title,
                version: root_info.version.clone(),
                author: root_info.author.clone(),
                notes: root_info.notes.clone(),
                wago_id: root_info.wago_id.clone(),
                curse_id: root_info.curse_id.clone(),
                wowi_id: root_info.wowi_id.clone(),
                tukui_id: root_info.tukui_id.clone(),
                interface_versions: root_info.interface_versions.clone(),
                fingerprint: None,
            });
        }
    }

    result.sort_by(|a, b| a.title.to_lowercase().cmp(&b.title.to_lowercase()));
    result
}

/// Selects the best `.toc` file inside `dir` according to the active `game_flavor`.
pub fn select_toc_file(dir: &Path, folder_name: &str, game_flavor: Option<&str>) -> Option<PathBuf> {
    let flavor = game_flavor.unwrap_or("retail").to_lowercase();

    let preferred_suffixes: &[&str] = match flavor.as_str() {
        "forever" => &["_Forever", "-Forever"],
        "classic_era" | "vanilla" => &["_Vanilla", "-Vanilla", "_Classic", "-Classic"],
        "classic" => &["_Mists", "-Mists", "_Cata", "-Cata", "_Classic", "-Classic"],
        "all" => &["", "_Mainline", "-Mainline", "_Forever", "-Forever"],
        _ => &["_Mainline", "-Mainline"],
    };

    // 1. Check exact `{folder_name}{suffix}.toc` in flavor priority order
    for suffix in preferred_suffixes {
        let candidate = dir.join(format!("{}{}.toc", folder_name, suffix));
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    // 2. Fallback to base `{folder_name}.toc`
    let base_toc = dir.join(format!("{}.toc", folder_name));
    if base_toc.is_file() {
        return Some(base_toc);
    }

    // 3. Scan directory for any `.toc` file, preferring flavor-matching suffixes
    let mut all_tocs: Vec<PathBuf> = fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .map_or(false, |ext| ext.eq_ignore_ascii_case("toc"))
        })
        .collect();

    all_tocs.sort();

    for suffix in preferred_suffixes {
        if suffix.is_empty() {
            continue;
        }
        let suffix_lower = format!("{}.toc", suffix.to_lowercase());
        if let Some(found) = all_tocs.iter().find(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.to_lowercase().ends_with(&suffix_lower))
                .unwrap_or(false)
        }) {
            return Some(found.clone());
        }
    }

    all_tocs.into_iter().next()
}

pub fn parse_toc_content(folder_name: &str, raw_bytes: &[u8]) -> RawTocInfo {
    let decoded = String::from_utf8_lossy(raw_bytes);
    let content = decoded.strip_prefix('\u{FEFF}').unwrap_or(&decoded);

    let mut title = folder_name.to_string();
    let mut version = "1.0.0".to_string();
    let mut author = "Unknown".to_string();
    let mut notes = None;
    let mut wago_id = None;
    let mut curse_id = None;
    let mut wowi_id = None;
    let mut tukui_id = None;
    let mut interface_versions: Vec<String> = Vec::new();
    let mut x_part_of = None;
    let mut dependencies: Vec<String> = Vec::new();

    for line in content.lines() {
        let trimmed = line.trim().trim_start_matches('\u{FEFF}');
        if !trimmed.starts_with("##") {
            continue;
        }

        let header_content = trimmed.trim_start_matches('#').trim();
        if let Some((key, val)) = header_content.split_once(':') {
            let key_lower = key.trim().to_lowercase();
            let val = val.trim();
            if val.is_empty() {
                continue;
            }

            match key_lower.as_str() {
                "title" => title = clean_wow_text(val),
                "version" => version = clean_wow_text(val),
                "author" => author = clean_wow_text(val),
                "notes" => notes = Some(clean_wow_text(val)),
                "x-wago-id" => wago_id = Some(val.to_string()),
                "x-curse-project-id" | "x-curse-id" => curse_id = Some(val.to_string()),
                "x-wowi-id" => wowi_id = Some(val.to_string()),
                "x-tukui-projectid" => tukui_id = Some(val.to_string()),
                "x-part-of" => x_part_of = Some(val.to_string()),
                "dependencies" | "requireddeps" | "dep" | "deps" => {
                    for dep in val.split(|c: char| c == ',' || c.is_whitespace()) {
                        let d = dep.trim();
                        if !d.is_empty() && !dependencies.iter().any(|x| x.eq_ignore_ascii_case(d)) {
                            dependencies.push(d.to_string());
                        }
                    }
                }
                "interface"
                | "interface-mainline"
                | "interface-forever"
                | "interface-vanilla"
                | "interface-classic"
                | "interface-cata"
                | "interface-mists"
                | "interface-bcc"
                | "interface-tbc"
                | "interface-wrath" => {
                    for iv in val.split(',') {
                        let clean_iv = iv.trim();
                        if !clean_iv.is_empty()
                            && !interface_versions.iter().any(|x| x == clean_iv)
                        {
                            interface_versions.push(clean_iv.to_string());
                        }
                    }
                }
                _ => {}
            }
        }
    }

    RawTocInfo {
        folder_name: folder_name.to_string(),
        title,
        version,
        author,
        notes,
        wago_id,
        curse_id,
        wowi_id,
        tukui_id,
        interface_versions,
        x_part_of,
        dependencies,
    }
}

pub fn parse_addon_dir_for_flavor(
    dir: &Path,
    folder_name: &str,
    game_flavor: Option<&str>,
) -> Option<RawTocInfo> {
    let toc_path = select_toc_file(dir, folder_name, game_flavor)?;
    let raw_bytes = fs::read(&toc_path).ok()?;
    let mut info = parse_toc_content(folder_name, &raw_bytes);
    info.interface_versions =
        filter_and_prioritize_interfaces(&info.interface_versions, game_flavor);
    Some(info)
}

/// Strips WoW UI escape sequences:
/// - `|cAARRGGBB` (hex color)
/// - `|cnColorName:` (named color)
/// - `|r` (color reset)
/// - `|Tpath:...|t` (inline texture)
/// - `|Aatlas:...|a` (inline atlas)
pub fn clean_wow_text(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();

    while let Some(c) = chars.next() {
        if c == '|' {
            if let Some(&next) = chars.peek() {
                if next == 'c' || next == 'C' {
                    chars.next(); // consume 'c'
                    if matches!(chars.peek(), Some(&'n') | Some(&'N')) {
                        // Named color: |cnColorName:
                        chars.next(); // consume 'n'
                        while let Some(ch) = chars.next() {
                            if ch == ':' {
                                break;
                            }
                        }
                    } else {
                        // Hex color: |cAARRGGBB (8 hex digits)
                        for _ in 0..8 {
                            if chars.peek().map_or(false, |ch| ch.is_ascii_hexdigit()) {
                                chars.next();
                            } else {
                                break;
                            }
                        }
                    }
                    continue;
                } else if next == 'r' || next == 'R' {
                    chars.next();
                    continue;
                } else if next == 'T' {
                    // Inline texture: |T...|t
                    chars.next();
                    while let Some(ch) = chars.next() {
                        if ch == '|' && matches!(chars.peek(), Some(&'t')) {
                            chars.next();
                            break;
                        }
                    }
                    continue;
                } else if next == 'A' {
                    // Inline atlas: |A...|a
                    chars.next();
                    while let Some(ch) = chars.next() {
                        if ch == '|' && matches!(chars.peek(), Some(&'a')) {
                            chars.next();
                            break;
                        }
                    }
                    continue;
                }
            }
        }
        out.push(c);
    }

    out.trim().to_string()
}

pub fn convert_scanned_to_addons_with_catalogue(
    scanned_list: Vec<ScannedAddon>,
    index: Option<&crate::sources::CatalogueIndex>,
) -> Vec<Addon> {
    let mut mapped_addons: Vec<Addon> = Vec::new();

    for s in scanned_list {
        let folder_lower = s.folder_name.to_lowercase();
        let title_lower = s.title.to_lowercase();

        // Default to "local" so unmatched addons do NOT spam Wago with guessed-slug 404s
        let mut matched_source = "local".to_string();
        let mut matched_id = format!("local:{}", s.folder_name);
        let mut matched_repo = None;
        let mut matched_wago_slug = s.wago_id.clone();
        let mut matched_wowi_id = s.wowi_id.clone();
        let mut matched_image = None;
        let mut matched_summary = s.notes.clone();

        // 1. Match ElvUI / Tukui (folder, title, or X-Tukui-ProjectID)
        if folder_lower == "elvui"
            || title_lower == "elvui"
            || s.folders.iter().any(|f| f.eq_ignore_ascii_case("elvui"))
        {
            matched_source = "tukui".to_string();
            matched_id = "tukui:elvui".to_string();
            matched_image = Some("https://storage.tukui.org/ElvUI-Logo.png".to_string());
        } else if folder_lower == "tukui"
            || title_lower == "tukui"
            || s.folders.iter().any(|f| f.eq_ignore_ascii_case("tukui"))
        {
            matched_source = "tukui".to_string();
            matched_id = "tukui:tukui".to_string();
            matched_image = Some("https://storage.tukui.org/Tukui-Logo.png".to_string());
        } else if let Some(idx) = index {
            // 2. Lookup in Open GitHub Catalogue (by curse_id, wago_id, wowi_id, folder, or title)
            if let Some(entry) = idx
                .lookup_full(
                    s.curse_id.as_deref(),
                    s.wago_id.as_deref(),
                    s.wowi_id.as_deref(),
                    &s.folder_name,
                )
                .or_else(|| {
                    idx.lookup_full(
                        s.curse_id.as_deref(),
                        s.wago_id.as_deref(),
                        s.wowi_id.as_deref(),
                        &s.title,
                    )
                })
            {
                matched_source = "github".to_string();
                matched_id = format!("github:{}", entry.full_name);
                matched_repo = Some(entry.full_name.clone());
                matched_wago_slug = entry.wago_id.clone().or_else(|| s.wago_id.clone());
                matched_wowi_id = entry.wowi_id.clone().or_else(|| s.wowi_id.clone());
                if matched_image.is_none() {
                    matched_image = crate::sources::github_avatar_url(&entry.full_name);
                }
                if matched_summary.is_none() || matched_summary.as_deref() == Some("") {
                    matched_summary = entry.description.clone();
                }
            }
        }

        // 3. Explicit fallbacks only (never guess random Wago slugs)
        if matched_source == "local" {
            if folder_lower == "dbm-core"
                || folder_lower == "dbm"
                || s.folders.iter().any(|f| f.eq_ignore_ascii_case("dbm-core"))
            {
                matched_source = "github".to_string();
                matched_id = "github:DeadlyBossMods/DBM-Retail".to_string();
                matched_repo = Some("DeadlyBossMods/DBM-Retail".to_string());
                matched_image = crate::sources::github_avatar_url("DeadlyBossMods/DBM-Retail");
            } else if folder_lower == "details"
                || s.folders.iter().any(|f| f.eq_ignore_ascii_case("details"))
            {
                matched_source = "wago".to_string();
                matched_id = "wago:details".to_string();
                matched_wago_slug = Some("details".to_string());
            } else if let Some(wid) = &s.wago_id {
                matched_source = "wago".to_string();
                matched_id = format!("wago:{}", wid);
                matched_wago_slug = Some(wid.clone());
            } else if let Some(wowi) = &s.wowi_id {
                let clean_wowi = wowi.trim();
                if !clean_wowi.is_empty() && clean_wowi != "0" {
                    matched_source = "wowi".to_string();
                    matched_id = format!("wowi:{}", clean_wowi);
                    matched_wowi_id = Some(clean_wowi.to_string());
                }
                matched_wago_slug = None;
            } else {
                matched_wago_slug = None;
            }
        }

        let iface = if s.interface_versions.is_empty() {
            None
        } else {
            Some(s.interface_versions)
        };

        let is_managed = matched_source != "local";

        mapped_addons.push(Addon {
            id: matched_id,
            name: s.title,
            author: s.author,
            source: matched_source,
            repo: matched_repo,
            wago_slug: matched_wago_slug,
            wowi_id: matched_wowi_id,
            installed_version: Some(s.version.clone()),
            latest_version: Some(s.version),
            has_update: false,
            folders: s.folders,
            download_url: None,
            summary: matched_summary,
            image_url: matched_image,
            updated_at: None,
            ignored: None,
            release_channel: None,
            interface_versions: iface,
            managed: is_managed,
            fingerprint: s.fingerprint,
            hidden: false,
            last_check_error: None,
        });
    }

    // Deduplicate and merge submodules that map to the same addon id
    let mut by_id: HashMap<String, Addon> = HashMap::new();
    for addon in mapped_addons {
        if let Some(existing) = by_id.get_mut(&addon.id) {
            for f in addon.folders {
                if !existing.folders.contains(&f) {
                    existing.folders.push(f);
                }
            }
            existing.folders.sort();
            existing.folders.dedup();
            if existing.installed_version.is_none() && addon.installed_version.is_some() {
                existing.installed_version = addon.installed_version;
            }
            if existing.image_url.is_none() && addon.image_url.is_some() {
                existing.image_url = addon.image_url;
            }
            if existing.interface_versions.is_none() && addon.interface_versions.is_some() {
                existing.interface_versions = addon.interface_versions;
            }
        } else {
            by_id.insert(addon.id.clone(), addon);
        }
    }

    let mut result: Vec<Addon> = by_id.into_values().collect();
    result.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    result
}

pub fn convert_scanned_to_addons(scanned_list: Vec<ScannedAddon>) -> Vec<Addon> {
    convert_scanned_to_addons_with_catalogue(scanned_list, None)
}
