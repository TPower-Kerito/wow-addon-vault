pub mod models;
pub mod config;
pub mod sources;
pub mod installer;
pub mod scanner;
pub mod state;

use std::sync::Arc;
use tauri_plugin_opener::OpenerExt;
use models::{
    Addon, AddonDetails, AddonVersion, AppUpdateInfo, FlavorInfo, GitHubRateLimit, RematchSummary,
    ScannedAddon, Settings, UpdateCheckResult, WagoSearchResult,
};
use state::AppState;

#[tauri::command]
async fn get_settings(state: tauri::State<'_, Arc<AppState>>) -> Result<Settings, String> {
    let _guard = state.vault_lock.lock().await;
    Ok(config::load_settings())
}

#[tauri::command]
async fn save_settings(
    state: tauri::State<'_, Arc<AppState>>,
    settings: Settings,
) -> Result<Settings, String> {
    let _guard = state.vault_lock.lock().await;
    config::save_settings(&settings)
}

#[tauri::command]
async fn get_detected_flavors(
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<Vec<FlavorInfo>, String> {
    let _guard = state.vault_lock.lock().await;
    let settings = config::load_settings();
    Ok(config::detect_flavors(&settings))
}

#[tauri::command]
fn auto_detect_wow_path() -> Option<String> {
    config::auto_detect_wow_root()
}

#[tauri::command]
async fn get_github_rate_limit(
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<GitHubRateLimit, String> {
    Ok(state.get_rate_limit().await)
}

#[tauri::command]
async fn get_addons(state: tauri::State<'_, Arc<AppState>>) -> Result<Vec<Addon>, String> {
    let _guard = state.vault_lock.lock().await;
    let settings = config::load_settings();
    let active_flavor = config::normalize_flavor_id(settings.game_flavor.as_deref());
    let active_wow_path = config::resolve_active_wow_path(&settings);
    let addons = config::load_addons_for_flavor(active_flavor);

    // Auto-migrate legacy ungrouped scan (e.g. if individual DBM-* or LittleWigs_* submodules exist)
    let has_legacy_submodules = addons.iter().any(|a| {
        a.id.starts_with("local:DBM-") && a.id != "local:DBM-Core"
            || a.id.starts_with("local:LittleWigs_")
            || a.id.starts_with("local:BigWigs_")
            || a.id.starts_with("local:RaiderIO_DB_")
    });

    if has_legacy_submodules && !active_wow_path.trim().is_empty() {
        if let Ok(scanned) =
            scanner::scan_addons_folder(&active_wow_path, Some(active_flavor))
        {
            let mut manual_addons: Vec<Addon> = addons
                .into_iter()
                .filter(|a| a.source == "github" || a.id.starts_with("github:"))
                .collect();
            let converted = scanner::convert_scanned_to_addons(scanned);
            manual_addons.extend(converted);
            let _ = config::save_addons_for_flavor(active_flavor, &manual_addons);
            return Ok(manual_addons);
        }
    }

    // Auto-sanitize update flags & flavor-specific TOC interface versions
    let mut modified = false;
    let mut cleaned_addons = addons;
    for a in &mut cleaned_addons {
        if !a.managed && a.has_update {
            a.has_update = false;
            modified = true;
        }
        if a.has_update {
            if a.download_url.is_none()
                || a.latest_version.is_none()
                || !is_version_newer(a.installed_version.as_deref(), a.latest_version.as_deref())
            {
                a.has_update = false;
                modified = true;
            }
        }
        if a.source == "github" && a.image_url.is_none() {
            if let Some(repo) = &a.repo {
                if let Some(avatar) = sources::github_avatar_url(repo) {
                    a.image_url = Some(avatar);
                    modified = true;
                }
            }
        }
        if let Some(ifaces) = &a.interface_versions {
            let filtered = scanner::filter_and_prioritize_interfaces(ifaces, Some(active_flavor));
            if filtered != *ifaces {
                a.interface_versions = if filtered.is_empty() {
                    None
                } else {
                    Some(filtered)
                };
                modified = true;
            }
        }
    }

    // Deduplicate any duplicates that might have been saved previously
    let mut unique_addons: Vec<Addon> = Vec::new();
    let mut seen_ids = std::collections::HashSet::new();
    let mut had_duplicates = false;
    for a in cleaned_addons {
        if seen_ids.insert(a.id.clone()) {
            unique_addons.push(a);
        } else {
            had_duplicates = true;
        }
    }

    if had_duplicates || modified {
        let _ = config::save_addons_for_flavor(active_flavor, &unique_addons);
    }

    Ok(unique_addons)
}

#[tauri::command]
fn scan_disk_addons() -> Result<Vec<ScannedAddon>, String> {
    let settings = config::load_settings();
    let active_flavor = config::normalize_flavor_id(settings.game_flavor.as_deref());
    let active_wow_path = config::resolve_active_wow_path(&settings);
    if active_wow_path.trim().is_empty() {
        return Err(format!(
            "No WoW directory detected for {}. Configure your WoW Root or flavor override in Settings.",
            config::flavor_label(Some(active_flavor))
        ));
    }
    scanner::scan_addons_folder(&active_wow_path, Some(active_flavor))
}

#[tauri::command]
async fn import_scanned_addons(
    state: tauri::State<'_, Arc<AppState>>,
    scanned: Vec<ScannedAddon>,
) -> Result<Vec<Addon>, String> {
    let (settings, active_flavor) = {
        let _guard = state.vault_lock.lock().await;
        let s = config::load_settings();
        let f = config::normalize_flavor_id(s.game_flavor.as_deref());
        (s, f)
    };

    let (_, index) =
        sources::get_addon_catalogue_with_index(state.inner(), settings.github_token.as_deref())
            .await;

    let _guard = state.vault_lock.lock().await;
    let current_addons = config::load_addons_for_flavor(active_flavor);
    let converted = scanner::convert_scanned_to_addons_with_catalogue(scanned, Some(&index));

    // Preserve existing image_urls from current_addons
    let mut img_cache: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for a in &current_addons {
        if let Some(img) = &a.image_url {
            img_cache.insert(a.id.clone(), img.clone());
            img_cache.insert(a.name.to_lowercase(), img.clone());
        }
    }

    let mut merged_addons = current_addons;

    for mut new_addon in converted {
        if new_addon.image_url.is_none() {
            if let Some(cached) = img_cache.get(&new_addon.id).or_else(|| img_cache.get(&new_addon.name.to_lowercase())) {
                new_addon.image_url = Some(cached.clone());
            }
        }

        // Match against existing addon to prevent duplicates
        let existing_pos = merged_addons.iter().position(|a| {
            a.id == new_addon.id
                || (a.repo.is_some() && a.repo == new_addon.repo)
                || (a.wago_slug.is_some() && a.wago_slug == new_addon.wago_slug)
                || a.name.eq_ignore_ascii_case(&new_addon.name)
                || a.folders.iter().any(|f| new_addon.folders.contains(f))
        });

        if let Some(pos) = existing_pos {
            let existing = &mut merged_addons[pos];
            for f in new_addon.folders {
                if !existing.folders.contains(&f) {
                    existing.folders.push(f);
                }
            }
            existing.folders.sort();
            existing.folders.dedup();

            // Upgrade source if new_addon matched GitHub or Tukui
            if (existing.source == "wago" || existing.source == "local")
                && (new_addon.source == "github" || new_addon.source == "tukui")
            {
                existing.source = new_addon.source;
                existing.id = new_addon.id;
                existing.repo = new_addon.repo;
                existing.managed = true;
            }
            if new_addon.fingerprint.is_some() {
                existing.fingerprint = new_addon.fingerprint;
            }
            if existing.interface_versions.is_none() && new_addon.interface_versions.is_some() {
                existing.interface_versions = new_addon.interface_versions;
            }

            if existing.installed_version.is_none() && new_addon.installed_version.is_some() {
                existing.installed_version = new_addon.installed_version;
            }
            if existing.image_url.is_none() && new_addon.image_url.is_some() {
                existing.image_url = new_addon.image_url;
            }
        } else {
            merged_addons.push(new_addon);
        }
    }

    // Deduplicate by id
    let mut deduped: Vec<Addon> = Vec::new();
    let mut seen_ids = std::collections::HashSet::new();
    for a in merged_addons {
        if seen_ids.insert(a.id.clone()) {
            deduped.push(a);
        }
    }

    config::save_addons_for_flavor(active_flavor, &deduped)?;
    Ok(deduped)
}

#[tauri::command]
async fn browse_addons(
    state: tauri::State<'_, Arc<AppState>>,
    page: u32,
    query: Option<String>,
    category: Option<String>,
    source_filter: Option<String>,
    sort_by: Option<String>,
) -> Result<Vec<WagoSearchResult>, String> {
    let settings = {
        let _guard = state.vault_lock.lock().await;
        config::load_settings()
    };
    let active_flavor = config::normalize_flavor_id(settings.game_flavor.as_deref());
    sources::browse_addons_combined(
        state.inner(),
        page,
        query,
        category,
        settings.github_token.as_deref(),
        Some(active_flavor),
        source_filter.as_deref(),
        sort_by.as_deref(),
    )
    .await
}

#[tauri::command]
async fn get_addon_details(
    state: tauri::State<'_, Arc<AppState>>,
    slug_or_id: String,
) -> Result<AddonDetails, String> {
    let settings = {
        let _guard = state.vault_lock.lock().await;
        config::load_settings()
    };
    let active_flavor = config::normalize_flavor_id(settings.game_flavor.as_deref());
    let active_label = config::flavor_label(Some(active_flavor)).to_string();
    let clean_id = slug_or_id.clone();

    // 1. Tukui check
    if clean_id.starts_with("tukui:") || clean_id == "elvui" || clean_id == "tukui" {
        let slug = clean_id.trim_start_matches("tukui:");
        if let Ok(t) = sources::fetch_tukui_addon(state.inner(), slug).await {
            let canonical_url = sources::canonical_source_url("tukui", &t.slug);
            let website_url = t
                .web_url
                .clone()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| canonical_url.clone());
            return Ok(AddonDetails {
                id: format!("tukui:{}", t.slug),
                name: t.name.clone(),
                author: t.author,
                summary: t.small_desc.unwrap_or_default(),
                description: t.desc.unwrap_or_else(|| "Tukui / ElvUI community addon.".to_string()),
                image_url: t.logo_url,
                screenshots: t.screenshot_url.into_iter().collect(),
                versions: vec![AddonVersion {
                    version: t.version.clone(),
                    game_version: active_label.clone(),
                    download_url: t.url.clone(),
                    release_date: t.last_update,
                    changelog: None,
                    stability: Some("Release".to_string()),
                }],
                download_url: Some(t.url),
                website_url,
                source_url: canonical_url,
                source: "tukui".to_string(),
                downloads: Some("Tukui Official".to_string()),
                latest_version: Some(t.version),
            });
        }
    }

    // 2. WoWInterface check
    if clean_id.starts_with("wowi:") {
        let wowi_id = clean_id.trim_start_matches("wowi:");
        if let Ok(details) =
            sources::fetch_wowi_details(state.inner(), wowi_id, Some(active_flavor)).await
        {
            return Ok(details);
        }
    }

    // 3. GitHub check (full release history + canonical source_url)
    if clean_id.starts_with("github:") {
        let repo = clean_id.trim_start_matches("github:");
        if let Ok(details) = sources::fetch_github_details(
            state.inner(),
            repo,
            settings.github_token.as_deref(),
            Some(active_flavor),
        )
        .await
        {
            return Ok(details);
        }
    }

    // 4. Wago / local details
    let slug = slug_or_id
        .trim_start_matches("wago:")
        .trim_start_matches("local:")
        .trim_start_matches("github:");

    match sources::fetch_wago_details(state.inner(), slug, Some(active_flavor)).await {
        Ok(details) => Ok(details),
        Err(err) => {
            let addons = config::load_addons_for_flavor(active_flavor);
            if let Some(local) = addons.iter().find(|a| {
                a.id == clean_id
                    || a.id == format!("local:{}", slug)
                    || a.wago_slug.as_deref() == Some(slug)
                    || a.name.to_lowercase() == slug.to_lowercase()
            }) {
                let canonical_url = if let Some(r) = &local.repo {
                    sources::canonical_source_url("github", r)
                } else if let Some(ws) = &local.wago_slug {
                    sources::canonical_source_url("wago", ws)
                } else if let Some(wi) = &local.wowi_id {
                    sources::canonical_source_url("wowi", wi)
                } else if local.source == "tukui" {
                    sources::canonical_source_url("tukui", &local.id)
                } else {
                    None
                };
                Ok(AddonDetails {
                    id: local.id.clone(),
                    name: local.name.clone(),
                    author: local.author.clone(),
                    summary: local.summary.clone().unwrap_or_default(),
                    description: local
                        .summary
                        .clone()
                        .unwrap_or_else(|| "Installed World of Warcraft Addon.".to_string()),
                    image_url: local.image_url.clone(),
                    screenshots: Vec::new(),
                    versions: local
                        .installed_version
                        .as_ref()
                        .map(|v| {
                            vec![AddonVersion {
                                version: v.clone(),
                                game_version: active_label.clone(),
                                download_url: local.download_url.clone().unwrap_or_default(),
                                release_date: None,
                                changelog: None,
                                stability: Some("Release".to_string()),
                            }]
                        })
                        .unwrap_or_default(),
                    download_url: local.download_url.clone(),
                    website_url: canonical_url.clone(),
                    source_url: canonical_url,
                    source: local.source.clone(),
                    downloads: None,
                    latest_version: local
                        .latest_version
                        .clone()
                        .or_else(|| local.installed_version.clone()),
                })
            } else {
                Err(err)
            }
        }
    }
}

#[tauri::command]
async fn add_addon_from_github(
    state: tauri::State<'_, Arc<AppState>>,
    repo: String,
) -> Result<Addon, String> {
    let (settings, active_flavor) = {
        let _guard = state.vault_lock.lock().await;
        let s = config::load_settings();
        let f = config::normalize_flavor_id(s.game_flavor.as_deref());
        (s, f)
    };
    let gh = sources::fetch_github_release(
        state.inner(),
        &repo,
        settings.github_token.as_deref(),
        Some(active_flavor),
        None,
    )
    .await?;

    let avatar_url = sources::github_avatar_url(&gh.repo);
    let addon = Addon {
        id: format!("github:{}", gh.repo),
        name: gh.name,
        author: gh.author,
        source: "github".to_string(),
        repo: Some(gh.repo),
        wago_slug: None,
        wowi_id: None,
        installed_version: None,
        latest_version: Some(gh.version),
        has_update: true,
        folders: Vec::new(),
        download_url: Some(gh.download_url),
        summary: Some(gh.summary),
        image_url: avatar_url,
        updated_at: gh.release_date,
        ignored: None,
        release_channel: None,
        interface_versions: None,
        managed: true,
        fingerprint: None,
        hidden: false,
        last_check_error: None,
    };

    let _guard = state.vault_lock.lock().await;
    let mut addons = config::load_addons_for_flavor(active_flavor);
    if let Some(idx) = addons.iter().position(|a| a.id == addon.id) {
        addons[idx] = addon.clone();
    } else {
        addons.push(addon.clone());
    }
    config::save_addons_for_flavor(active_flavor, &addons)?;

    Ok(addon)
}

#[tauri::command]
async fn add_addon_from_wago(
    state: tauri::State<'_, Arc<AppState>>,
    slug: String,
) -> Result<Addon, String> {
    if slug.starts_with("github:") {
        return add_addon_from_github(state, slug.trim_start_matches("github:").to_string()).await;
    }
    if slug.starts_with("tukui:") {
        return add_addon_from_tukui(state, slug.trim_start_matches("tukui:").to_string()).await;
    }
    if slug.starts_with("wowi:") {
        return add_addon_from_wowi(state, slug.trim_start_matches("wowi:").to_string()).await;
    }
    let active_flavor = {
        let _guard = state.vault_lock.lock().await;
        let s = config::load_settings();
        config::normalize_flavor_id(s.game_flavor.as_deref())
    };
    let addon =
        sources::fetch_wago_addon(state.inner(), &slug, Some(active_flavor)).await?;

    let _guard = state.vault_lock.lock().await;
    let mut addons = config::load_addons_for_flavor(active_flavor);
    if let Some(idx) = addons.iter().position(|a| a.id == addon.id) {
        addons[idx] = addon.clone();
    } else {
        addons.push(addon.clone());
    }
    config::save_addons_for_flavor(active_flavor, &addons)?;

    Ok(addon)
}

#[tauri::command]
async fn add_addon_from_tukui(
    state: tauri::State<'_, Arc<AppState>>,
    slug: String,
) -> Result<Addon, String> {
    let active_flavor = {
        let _guard = state.vault_lock.lock().await;
        let s = config::load_settings();
        config::normalize_flavor_id(s.game_flavor.as_deref())
    };
    let t = sources::fetch_tukui_addon(state.inner(), &slug).await?;
    let folders = t.directories.clone().unwrap_or_else(|| vec![t.name.clone()]);
    let addon = Addon {
        id: format!("tukui:{}", t.slug),
        name: t.name,
        author: t.author,
        source: "tukui".to_string(),
        repo: None,
        wago_slug: None,
        wowi_id: None,
        installed_version: None,
        latest_version: Some(t.version),
        has_update: true,
        folders,
        download_url: Some(t.url),
        summary: t.small_desc,
        image_url: t.logo_url,
        updated_at: t.last_update,
        ignored: None,
        release_channel: None,
        interface_versions: None,
        managed: true,
        fingerprint: None,
        hidden: false,
        last_check_error: None,
    };

    let _guard = state.vault_lock.lock().await;
    let mut addons = config::load_addons_for_flavor(active_flavor);
    if let Some(idx) = addons.iter().position(|a| a.id == addon.id) {
        addons[idx] = addon.clone();
    } else {
        addons.push(addon.clone());
    }
    config::save_addons_for_flavor(active_flavor, &addons)?;

    Ok(addon)
}

#[tauri::command]
async fn add_addon_from_wowi(
    state: tauri::State<'_, Arc<AppState>>,
    id_or_url: String,
) -> Result<Addon, String> {
    let active_flavor = {
        let _guard = state.vault_lock.lock().await;
        let s = config::load_settings();
        config::normalize_flavor_id(s.game_flavor.as_deref())
    };
    let addon = sources::fetch_wowi_addon(state.inner(), &id_or_url, Some(active_flavor)).await?;

    let _guard = state.vault_lock.lock().await;
    let mut addons = config::load_addons_for_flavor(active_flavor);
    if let Some(idx) = addons.iter().position(|a| a.id == addon.id) {
        addons[idx] = addon.clone();
    } else {
        addons.push(addon.clone());
    }
    config::save_addons_for_flavor(active_flavor, &addons)?;

    Ok(addon)
}

#[tauri::command]
async fn link_addon_source(
    state: tauri::State<'_, Arc<AppState>>,
    addon_id: String,
    source: String,
    target: String,
) -> Result<Addon, String> {
    let (settings, active_flavor, mut item) = {
        let _guard = state.vault_lock.lock().await;
        let settings = config::load_settings();
        let active_flavor = config::normalize_flavor_id(settings.game_flavor.as_deref());
        let addons = config::load_addons_for_flavor(active_flavor);
        let item = addons
            .into_iter()
            .find(|a| a.id == addon_id)
            .ok_or_else(|| "Addon not found in vault".to_string())?;
        (settings, active_flavor, item)
    };

    let clean_target = target.trim();
    if clean_target.is_empty() {
        return Err("Target cannot be empty.".to_string());
    }

    if source == "github" {
        let clean_repo = sources::parse_github_repo(clean_target)?;

        if let Ok(gh) = sources::fetch_github_release(
            state.inner(),
            &clean_repo,
            settings.github_token.as_deref(),
            Some(active_flavor),
            item.release_channel.as_deref(),
        )
        .await
        {
            item.name = gh.name;
            item.source = "github".to_string();
            item.id = format!("github:{}", gh.repo);
            item.repo = Some(gh.repo);
            item.wago_slug = None;
            item.latest_version = Some(gh.version.clone());
            item.download_url = Some(gh.download_url);
            item.summary = Some(gh.summary);
            item.updated_at = gh.release_date;
            item.has_update = is_version_newer(item.installed_version.as_deref(), Some(&gh.version));
        } else {
            item.source = "github".to_string();
            item.id = format!("github:{}", clean_repo);
            item.repo = Some(clean_repo);
            item.wago_slug = None;
        }
    } else if source == "tukui" {
        let slug = clean_target
            .trim_start_matches("tukui:")
            .trim_start_matches("https://www.tukui.org/")
            .trim_start_matches("https://api.tukui.org/v1/addon/")
            .trim_end_matches('/');

        if let Ok(t) = sources::fetch_tukui_addon(state.inner(), slug).await {
            item.name = t.name;
            item.source = "tukui".to_string();
            item.id = format!("tukui:{}", t.slug);
            item.repo = None;
            item.wago_slug = None;
            item.latest_version = Some(t.version.clone());
            item.download_url = Some(t.url);
            item.image_url = t.logo_url;
            item.summary = t.small_desc;
            item.has_update = is_version_newer(item.installed_version.as_deref(), Some(&t.version));
        } else {
            item.source = "tukui".to_string();
            item.id = format!("tukui:{}", slug);
            item.repo = None;
            item.wago_slug = None;
        }
    } else if source == "wago" {
        let slug = clean_target
            .trim_start_matches("wago:")
            .trim_start_matches("https://addons.wago.io/addons/")
            .trim_end_matches('/');

        if let Ok(wago) =
            sources::fetch_wago_addon(state.inner(), slug, Some(active_flavor)).await
        {
            item.name = wago.name;
            item.source = "wago".to_string();
            item.id = format!("wago:{}", slug);
            item.wago_slug = Some(slug.to_string());
            item.repo = None;
            item.latest_version = wago.latest_version.clone();
            item.download_url = wago.download_url;
            item.image_url = wago.image_url;
            item.summary = wago.summary;
            item.has_update = is_version_newer(item.installed_version.as_deref(), wago.latest_version.as_deref());
        } else {
            item.source = "wago".to_string();
            item.id = format!("wago:{}", slug);
            item.wago_slug = Some(slug.to_string());
            item.repo = None;
        }
    } else if source == "wowi" {
        let wowi_id = sources::parse_wowi_id(clean_target)?;

        if let Ok(wowi) =
            sources::fetch_wowi_addon(state.inner(), &wowi_id, Some(active_flavor)).await
        {
            item.name = wowi.name;
            item.source = "wowi".to_string();
            item.id = format!("wowi:{}", wowi_id);
            item.wowi_id = Some(wowi_id);
            item.repo = None;
            item.wago_slug = None;
            item.latest_version = wowi.latest_version.clone();
            item.download_url = wowi.download_url;
            item.image_url = wowi.image_url;
            item.summary = wowi.summary;
            item.updated_at = wowi.updated_at;
            item.has_update = is_version_newer(item.installed_version.as_deref(), wowi.latest_version.as_deref());
        } else {
            item.source = "wowi".to_string();
            item.id = format!("wowi:{}", wowi_id);
            item.wowi_id = Some(wowi_id);
            item.repo = None;
            item.wago_slug = None;
        }
    } else {
        return Err("Invalid source type. Supported: github, wago, tukui, wowi".to_string());
    }

    item.managed = true;
    item.last_check_error = None;
    let active_wow_path = config::resolve_active_wow_path(&settings);
    if !active_wow_path.trim().is_empty() && !item.folders.is_empty() {
        let p = std::path::Path::new(active_wow_path.trim());
        let addons_dir = if p.ends_with("AddOns") {
            p.to_path_buf()
        } else {
            p.join("Interface").join("AddOns")
        };
        if let Some(fp) =
            scanner::compute_addon_fingerprint(&addons_dir, &item.folders, Some(active_flavor))
        {
            item.fingerprint = Some(fp);
        }
    }

    let _guard = state.vault_lock.lock().await;
    let mut addons = config::load_addons_for_flavor(active_flavor);
    if let Some(idx) = addons.iter().position(|a| a.id == addon_id) {
        addons[idx] = item.clone();
        config::save_addons_for_flavor(active_flavor, &addons)?;
    }
    Ok(item)
}

#[tauri::command]
async fn install_specific_version(
    state: tauri::State<'_, Arc<AppState>>,
    addon_id: String,
    version: String,
    download_url: String,
) -> Result<Addon, String> {
    let (settings, active_flavor, active_wow_path, mut target) = {
        let _guard = state.vault_lock.lock().await;
        let settings = config::load_settings();
        let active_flavor = config::normalize_flavor_id(settings.game_flavor.as_deref());
        let active_wow_path = config::resolve_active_wow_path(&settings);
        if active_wow_path.trim().is_empty() {
            return Err(format!(
                "No WoW directory configured for {}. Please configure it in Settings before installing.",
                config::flavor_label(Some(active_flavor))
            ));
        }

        let addons = config::load_addons_for_flavor(active_flavor);
        let target = if let Some(existing) = addons.into_iter().find(|a| a.id == addon_id) {
            existing
        } else {
            let clean_slug = addon_id.trim_start_matches("wago:");
            Addon {
                id: addon_id.clone(),
                name: clean_slug.to_string(),
                author: "Author".to_string(),
                source: "wago".to_string(),
                repo: None,
                wago_slug: Some(clean_slug.to_string()),
                wowi_id: None,
                installed_version: None,
                latest_version: Some(version.clone()),
                has_update: true,
                folders: Vec::new(),
                download_url: Some(download_url.clone()),
                summary: None,
                image_url: None,
                updated_at: None,
                ignored: None,
                release_channel: None,
                interface_versions: None,
                managed: true,
                fingerprint: None,
                hidden: false,
                last_check_error: None,
            }
        };
        (settings, active_flavor, active_wow_path, target)
    };

    target.latest_version = Some(version);
    target.download_url = Some(download_url);

    installer::install_or_update_addon(
        &state.http,
        &mut target,
        &active_wow_path,
        settings.github_token.as_deref(),
        Some(active_flavor),
    )
    .await?;

    let _guard = state.vault_lock.lock().await;
    let mut addons = config::load_addons_for_flavor(active_flavor);
    if let Some(idx) = addons.iter().position(|a| a.id == addon_id) {
        addons[idx] = target.clone();
    } else {
        addons.push(target.clone());
    }
    config::save_addons_for_flavor(active_flavor, &addons)?;

    Ok(target)
}

fn normalize_version_str(v: &str) -> String {
    let mut s = v.trim().to_lowercase();
    for suffix in &[
        "-retail", "-classic", "-forever", "-mainline", "-release", "-bcc", "-wrath", "-mop",
        "-tww", "-beta", "-alpha",
    ] {
        if s.ends_with(suffix) {
            s.truncate(s.len() - suffix.len());
        }
    }

    let mut core = String::new();
    let mut started = false;
    for c in s.chars() {
        if c.is_ascii_digit() {
            started = true;
            core.push(c);
        } else if started && (c == '.' || c == '-' || c == '_') {
            core.push(c);
        } else if started && !c.is_alphanumeric() {
            break;
        }
    }

    if !core.is_empty() {
        core.trim_matches(|c: char| !c.is_ascii_alphanumeric()).to_string()
    } else {
        s.trim_start_matches('v').to_string()
    }
}

fn parse_version_parts(v: &str) -> Vec<u64> {
    let norm = normalize_version_str(v);
    norm.split(|c: char| c == '.' || c == '-' || c == '_')
        .filter_map(|p| p.parse::<u64>().ok())
        .collect()
}

fn is_version_newer(installed: Option<&str>, latest: Option<&str>) -> bool {
    let lat = match latest {
        Some(l) => l.trim(),
        None => return false,
    };
    if lat.is_empty() || lat == "-" || lat == "none" || lat.eq_ignore_ascii_case("unknown") {
        return false;
    }

    let inst = match installed {
        Some(i) => i.trim(),
        None => return true,
    };
    if inst.is_empty() {
        return true;
    }

    let inst_clean = inst.trim_start_matches(|c| c == 'v' || c == 'V').trim();
    let lat_clean = lat.trim_start_matches(|c| c == 'v' || c == 'V').trim();
    if inst_clean.eq_ignore_ascii_case(lat_clean) {
        return false;
    }

    let norm_inst = normalize_version_str(inst);
    let norm_lat = normalize_version_str(lat);

    if norm_inst.eq_ignore_ascii_case(&norm_lat) {
        return false;
    }

    let parts_inst = parse_version_parts(inst);
    let parts_lat = parse_version_parts(lat);

    if !parts_inst.is_empty() && !parts_lat.is_empty() {
        let max_len = parts_inst.len().max(parts_lat.len());
        for i in 0..max_len {
            let part_inst = parts_inst.get(i).copied().unwrap_or(0);
            let part_lat = parts_lat.get(i).copied().unwrap_or(0);
            if part_lat > part_inst {
                return true;
            } else if part_lat < part_inst {
                return false;
            }
        }
        return false;
    }

    norm_inst.to_lowercase() != norm_lat.to_lowercase()
}

#[tauri::command]
async fn install_or_update(
    state: tauri::State<'_, Arc<AppState>>,
    addon_id: String,
    skip_refresh: Option<bool>,
) -> Result<Addon, String> {
    let (settings, active_flavor, active_wow_path, mut target) = {
        let _guard = state.vault_lock.lock().await;
        let settings = config::load_settings();
        let active_flavor = config::normalize_flavor_id(settings.game_flavor.as_deref());
        let active_wow_path = config::resolve_active_wow_path(&settings);
        if active_wow_path.trim().is_empty() {
            return Err(format!(
                "No WoW directory configured for {}. Please set your WoW Root or flavor override in Settings.",
                config::flavor_label(Some(active_flavor))
            ));
        }

        let addons = config::load_addons_for_flavor(active_flavor);
        let target = addons
            .into_iter()
            .find(|a| a.id == addon_id)
            .ok_or_else(|| "Addon not found in vault".to_string())?;
        (settings, active_flavor, active_wow_path, target)
    };

    let should_refresh = !skip_refresh.unwrap_or(false) || target.download_url.is_none();

    if should_refresh {
        if target.source == "github" {
            if let Some(repo) = &target.repo {
                match sources::fetch_github_update(
                    state.inner(),
                    repo,
                    settings.github_token.as_deref(),
                    Some(active_flavor),
                    target.release_channel.as_deref(),
                )
                .await
                {
                    Ok(upd) => {
                        target.latest_version = Some(upd.version);
                        target.download_url = Some(upd.download_url);
                        if upd.release_date.is_some() {
                            target.updated_at = upd.release_date;
                        }
                    }
                    Err(err) => {
                        if target.download_url.is_none() || err.contains("No compatible") {
                            return Err(format!("Could not fetch GitHub release: {}", err));
                        }
                    }
                }
            }
        } else if target.source == "tukui" {
            let slug = target.id.trim_start_matches("tukui:").to_string();
            if let Ok(t) = sources::fetch_tukui_addon(state.inner(), &slug).await {
                target.latest_version = Some(t.version);
                target.download_url = Some(t.url);
            }
        } else if target.source == "wowi" {
            let wowi_id = target
                .wowi_id
                .clone()
                .unwrap_or_else(|| target.id.trim_start_matches("wowi:").to_string());
            match sources::fetch_wowi_addon(state.inner(), &wowi_id, Some(active_flavor)).await {
                Ok(updated_wowi) => {
                    target.latest_version = updated_wowi.latest_version;
                    target.download_url = updated_wowi.download_url;
                    if updated_wowi.updated_at.is_some() {
                        target.updated_at = updated_wowi.updated_at;
                    }
                }
                Err(err) => {
                    if target.download_url.is_none() {
                        return Err(format!("Could not fetch download file from WoWInterface: {}", err));
                    }
                }
            }
        } else if target.source == "wago" {
            if let Some(slug) = &target.wago_slug {
                match sources::fetch_wago_addon(state.inner(), slug, Some(active_flavor)).await {
                    Ok(updated_wago) => {
                        target.latest_version = updated_wago.latest_version;
                        target.download_url = updated_wago.download_url;
                    }
                    Err(err) => {
                        if target.download_url.is_none() || err.contains("No compatible") {
                            target.has_update = false;
                            let _guard = state.vault_lock.lock().await;
                            let mut addons = config::load_addons_for_flavor(active_flavor);
                            if let Some(idx) = addons.iter().position(|a| a.id == addon_id) {
                                addons[idx] = target.clone();
                                let _ = config::save_addons_for_flavor(active_flavor, &addons);
                            }
                            return Err(format!("Could not fetch download file from Wago: {}", err));
                        }
                    }
                }
            }
        }
    }

    if target.download_url.is_none() {
        target.has_update = false;
        let _guard = state.vault_lock.lock().await;
        let mut addons = config::load_addons_for_flavor(active_flavor);
        if let Some(idx) = addons.iter().position(|a| a.id == addon_id) {
            addons[idx] = target.clone();
            let _ = config::save_addons_for_flavor(active_flavor, &addons);
        }
        return Err(format!("No downloadable file found for {}", target.name));
    }

    installer::install_or_update_addon(
        &state.http,
        &mut target,
        &active_wow_path,
        settings.github_token.as_deref(),
        Some(active_flavor),
    )
    .await?;

    target.has_update = false;

    let _guard = state.vault_lock.lock().await;
    let mut addons = config::load_addons_for_flavor(active_flavor);
    if let Some(idx) = addons.iter().position(|a| a.id == addon_id) {
        addons[idx] = target.clone();
        config::save_addons_for_flavor(active_flavor, &addons)?;
    }

    Ok(target)
}

#[tauri::command]
async fn check_all_updates(
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<UpdateCheckResult, String> {
    let (settings, active_flavor, addons) = {
        let _guard = state.vault_lock.lock().await;
        let s = config::load_settings();
        let f = config::normalize_flavor_id(s.game_flavor.as_deref());
        let list = config::load_addons_for_flavor(f);
        (s, f, list)
    };

    let semaphore = std::sync::Arc::new(tokio::sync::Semaphore::new(8));
    let mut join_set = tokio::task::JoinSet::new();

    // (idx, addon, was_checked, had_error, was_skipped_unmanaged)
    for (idx, mut addon) in addons.into_iter().enumerate() {
        let sem = semaphore.clone();
        let app_state = state.inner().clone();
        let token = settings.github_token.clone();
        let flavor = active_flavor.to_string();

        join_set.spawn(async move {
            let _permit = sem.acquire().await;

            if addon.ignored.unwrap_or(false) {
                addon.has_update = false;
                addon.last_check_error = None;
                return (idx, addon, false, false, false);
            }

            if !addon.managed || addon.source == "local" {
                addon.has_update = false;
                return (idx, addon, false, false, true);
            }

            let mut failed = false;

            if addon.source == "github" {
                if let Some(repo) = addon.repo.clone() {
                    match sources::fetch_github_update(
                        &app_state,
                        &repo,
                        token.as_deref(),
                        Some(flavor.as_str()),
                        addon.release_channel.as_deref(),
                    )
                    .await
                    {
                        Ok(upd) => {
                            let has_new = is_version_newer(
                                addon.installed_version.as_deref(),
                                Some(&upd.version),
                            );
                            addon.latest_version = Some(upd.version);
                            addon.download_url = Some(upd.download_url);
                            if upd.release_date.is_some() {
                                addon.updated_at = upd.release_date;
                            }
                            if addon.image_url.is_none() {
                                addon.image_url = sources::github_avatar_url(&repo);
                            }
                            addon.has_update = has_new;
                            addon.last_check_error = None;
                        }
                        Err(err) => {
                            addon.last_check_error = Some(err);
                            addon.has_update = false;
                            failed = true;
                        }
                    }
                } else {
                    addon.last_check_error =
                        Some("Missing GitHub repository link.".to_string());
                    addon.has_update = false;
                    failed = true;
                }
            } else if addon.source == "tukui" {
                let slug = addon.id.trim_start_matches("tukui:").to_string();
                match sources::fetch_tukui_addon(&app_state, &slug).await {
                    Ok(t) => {
                        let has_new = is_version_newer(
                            addon.installed_version.as_deref(),
                            Some(&t.version),
                        );
                        addon.latest_version = Some(t.version);
                        addon.download_url = Some(t.url);
                        addon.has_update = has_new;
                        addon.last_check_error = None;
                        if addon.image_url.is_none() && t.logo_url.is_some() {
                            addon.image_url = t.logo_url;
                        }
                    }
                    Err(err) => {
                        addon.last_check_error = Some(err);
                        addon.has_update = false;
                        failed = true;
                    }
                }
            } else if addon.source == "wowi" {
                let wowi_id = addon
                    .wowi_id
                    .clone()
                    .unwrap_or_else(|| addon.id.trim_start_matches("wowi:").to_string());
                match sources::fetch_wowi_addon(&app_state, &wowi_id, Some(flavor.as_str())).await {
                    Ok(wowi_addon) => {
                        let has_new = is_version_newer(
                            addon.installed_version.as_deref(),
                            wowi_addon.latest_version.as_deref(),
                        ) && wowi_addon.download_url.is_some();
                        addon.latest_version = wowi_addon.latest_version;
                        addon.download_url = wowi_addon.download_url;
                        addon.has_update = has_new;
                        addon.last_check_error = None;
                        if addon.image_url.is_none() && wowi_addon.image_url.is_some() {
                            addon.image_url = wowi_addon.image_url;
                        }
                    }
                    Err(err) => {
                        addon.last_check_error = Some(err);
                        addon.has_update = false;
                        failed = true;
                    }
                }
            } else if addon.source == "wago" {
                if let Some(slug) = addon.wago_slug.clone() {
                    match sources::fetch_wago_addon(&app_state, &slug, Some(flavor.as_str())).await
                    {
                        Ok(wago_addon) => {
                            let has_new = is_version_newer(
                                addon.installed_version.as_deref(),
                                wago_addon.latest_version.as_deref(),
                            ) && wago_addon.download_url.is_some();

                            addon.latest_version = wago_addon.latest_version;
                            addon.download_url = wago_addon.download_url;
                            addon.has_update = has_new;
                            addon.last_check_error = None;
                            // Sync canonical Wago slug & id (e.g. `Plater` -> `plater-nameplates`)
                            if let Some(canon_slug) = wago_addon.wago_slug {
                                if !canon_slug.is_empty() {
                                    addon.wago_slug = Some(canon_slug.clone());
                                    addon.id = format!("wago:{}", canon_slug);
                                }
                            }
                            if addon.image_url.is_none() && wago_addon.image_url.is_some() {
                                addon.image_url = wago_addon.image_url;
                            }
                        }
                        Err(err) => {
                            let formatted = if err.contains("404") {
                                format!(
                                    "Wago 404 for slug '{}' (broken/legacy link — run Rematch Sources)",
                                    slug
                                )
                            } else {
                                err
                            };
                            addon.last_check_error = Some(formatted);
                            addon.has_update = false;
                            failed = true;
                        }
                    }
                } else {
                    addon.last_check_error =
                        Some("Missing Wago slug — run Rematch Sources.".to_string());
                    addon.has_update = false;
                    failed = true;
                }
            } else {
                addon.last_check_error = Some(format!("Unknown addon source '{}'.", addon.source));
                addon.has_update = false;
                failed = true;
            }

            (idx, addon, true, failed, false)
        });
    }

    let mut indexed_addons: Vec<(usize, Addon)> = Vec::new();
    let mut checked = 0usize;
    let mut failed_count = 0usize;
    let mut skipped_unmanaged = 0usize;

    while let Some(res) = join_set.join_next().await {
        if let Ok((idx, addon, was_checked, had_err, was_skipped)) = res {
            if was_checked {
                checked += 1;
            }
            if had_err {
                failed_count += 1;
            }
            if was_skipped {
                skipped_unmanaged += 1;
            }
            indexed_addons.push((idx, addon));
        }
    }

    indexed_addons.sort_by_key(|(idx, _)| *idx);
    // Deduplicate cleanly in case canonical Wago slug sync collided with an existing entry
    let mut final_addons: Vec<Addon> = Vec::new();
    let mut seen_ids = std::collections::HashSet::new();
    for (_, a) in indexed_addons {
        if seen_ids.insert(a.id.clone()) {
            final_addons.push(a);
        }
    }
    let updates_available = final_addons
        .iter()
        .filter(|a| a.managed && !a.ignored.unwrap_or(false) && a.has_update)
        .count();

    let _guard = state.vault_lock.lock().await;
    config::save_addons_for_flavor(active_flavor, &final_addons)?;
    Ok(UpdateCheckResult {
        addons: final_addons,
        checked,
        updates_available,
        failed_count,
        skipped_unmanaged,
    })
}

fn normalize_match_key(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect()
}

/// Re-reads local `.toc` metadata (`X-Wago-ID`, `X-WoWI-ID`, `X-Tukui-ProjectID`, and local
/// `X-Curse-Project-ID` cross-referenced against `addons.csv`), repairs broken `404` / legacy
/// Wago slugs, and backfills missing thumbnails (`GatherMate2`, `KeystoneLoot`, `MiniCC`, etc.).
/// Strictly ZERO CurseForge or Overwolf network requests.
#[tauri::command]
async fn rematch_addon_sources(
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<RematchSummary, String> {
    let (settings, active_flavor, active_wow_path, addons) = {
        let _guard = state.vault_lock.lock().await;
        let s = config::load_settings();
        let f = config::normalize_flavor_id(s.game_flavor.as_deref());
        let p = config::resolve_active_wow_path(&s);
        let list = config::load_addons_for_flavor(f);
        (s, f, p, list)
    };

    let addons_dir = if !active_wow_path.trim().is_empty() {
        let p = std::path::Path::new(active_wow_path.trim());
        let dir = if p.ends_with("AddOns") {
            p.to_path_buf()
        } else {
            p.join("Interface").join("AddOns")
        };
        if dir.exists() {
            Some(dir)
        } else {
            None
        }
    } else {
        None
    };

    let (_, catalogue_index) =
        sources::get_addon_catalogue_with_index(state.inner(), settings.github_token.as_deref())
            .await;
    let wowi_list = sources::get_wowi_filelist(state.inner()).await;

    let semaphore = std::sync::Arc::new(tokio::sync::Semaphore::new(6));
    let cat_arc = std::sync::Arc::new(catalogue_index);
    let wowi_arc = std::sync::Arc::new(wowi_list);
    let mut join_set = tokio::task::JoinSet::new();

    for (idx, mut addon) in addons.into_iter().enumerate() {
        let sem = semaphore.clone();
        let app_state = state.inner().clone();
        let flavor = active_flavor.to_string();
        let dir_opt = addons_dir.clone();
        let cat = cat_arc.clone();
        let wowi_items = wowi_arc.clone();

        join_set.spawn(async move {
            let _permit = sem.acquire().await;

            let mut was_rematched = false;
            let mut thumb_backfilled = false;

            // Step 1: Re-read local `.toc` metadata from disk if available
            let mut toc_wago_id: Option<String> = None;
            let mut toc_curse_id: Option<String> = None;
            let mut toc_wowi_id: Option<String> = None;
            let mut toc_tukui_id: Option<String> = None;
            let mut toc_interfaces: Vec<String> = Vec::new();

            if let Some(dir) = &dir_opt {
                for folder in &addon.folders {
                    let fpath = dir.join(folder);
                    if let Some(info) =
                        scanner::parse_addon_dir_for_flavor(&fpath, folder, Some(flavor.as_str()))
                    {
                        if toc_wago_id.is_none() {
                            toc_wago_id = info.wago_id;
                        }
                        if toc_curse_id.is_none() {
                            toc_curse_id = info.curse_id;
                        }
                        if toc_wowi_id.is_none() {
                            toc_wowi_id = info.wowi_id;
                        }
                        if toc_tukui_id.is_none() {
                            toc_tukui_id = info.tukui_id;
                        }
                        for iv in info.interface_versions {
                            if !toc_interfaces.contains(&iv) {
                                toc_interfaces.push(iv);
                            }
                        }
                    }
                }
                if !toc_interfaces.is_empty() {
                    addon.interface_versions = Some(scanner::filter_and_prioritize_interfaces(
                        &toc_interfaces,
                        Some(flavor.as_str()),
                    ));
                }
                if let Some(fp) =
                    scanner::compute_addon_fingerprint(dir, &addon.folders, Some(flavor.as_str()))
                {
                    addon.fingerprint = Some(fp);
                }
            }

            // Step 2: Detect whether this addon has a broken/legacy link that needs repair
            let has_broken_error = addon
                .last_check_error
                .as_deref()
                .map(|e| e.contains("404") || e.contains("not found") || e.contains("Missing"))
                .unwrap_or(false);

            let mut wago_broken = false;
            if addon.source == "wago" && !has_broken_error {
                if let Some(slug) = &addon.wago_slug {
                    match sources::fetch_wago_details(&app_state, slug, Some(flavor.as_str())).await
                    {
                        Ok(det) => {
                            // Always sync canonical Wago slug (e.g. `Plater` -> `plater-nameplates`)
                            // and backfill missing thumbnail (`BugGrabber`, `CraftSim`, `RareScanner`, etc.)
                            let real_slug = det.id.trim_start_matches("wago:").to_string();
                            if !real_slug.is_empty() && addon.wago_slug.as_deref() != Some(real_slug.as_str()) {
                                addon.wago_slug = Some(real_slug.clone());
                                addon.id = format!("wago:{}", real_slug);
                                was_rematched = true;
                            }
                            if addon.image_url.is_none() && det.image_url.is_some() {
                                addon.image_url = det.image_url;
                                thumb_backfilled = true;
                            }
                            if det.download_url.is_some() && addon.download_url.is_none() {
                                addon.download_url = det.download_url;
                            }
                            if det.latest_version.is_some() && addon.latest_version.is_none() {
                                addon.latest_version = det.latest_version;
                            }
                        }
                        Err(err) => {
                            if err.contains("404") {
                                wago_broken = true;
                            }
                        }
                    }
                } else {
                    wago_broken = true;
                }
            }

            let needs_repair = has_broken_error || wago_broken || addon.source == "local";

            if needs_repair {
                let primary_folder = addon
                    .folders
                    .first()
                    .map(|s| s.as_str())
                    .unwrap_or(addon.name.as_str());

                // 2a. Tukui / ElvUI check
                let is_elvui = primary_folder.eq_ignore_ascii_case("elvui")
                    || addon.name.eq_ignore_ascii_case("elvui");
                let is_tukui = primary_folder.eq_ignore_ascii_case("tukui")
                    || addon.name.eq_ignore_ascii_case("tukui");

                if is_elvui || is_tukui {
                    let slug = if is_elvui { "elvui" } else { "tukui" };
                    addon.source = "tukui".to_string();
                    addon.id = format!("tukui:{}", slug);
                    addon.repo = None;
                    addon.wago_slug = None;
                    addon.managed = true;
                    addon.last_check_error = None;
                    if addon.image_url.is_none() {
                        addon.image_url = Some(if is_elvui {
                            "https://storage.tukui.org/ElvUI-Logo.png".to_string()
                        } else {
                            "https://storage.tukui.org/Tukui-Logo.png".to_string()
                        });
                        thumb_backfilled = true;
                    }
                    was_rematched = true;
                } else if let Some(entry) = cat
                    .lookup_full(
                        toc_curse_id.as_deref(),
                        toc_wago_id.as_deref(),
                        toc_wowi_id.as_deref(),
                        primary_folder,
                    )
                    .or_else(|| {
                        cat.lookup_full(
                            toc_curse_id.as_deref(),
                            toc_wago_id.as_deref(),
                            toc_wowi_id.as_deref(),
                            &addon.name,
                        )
                    })
                {
                    // 2b. GitHub Catalogue match (including local X-Curse-Project-ID cross-reference)
                    if sources::catalogue_entry_supports_flavor(entry, &flavor) {
                        addon.source = "github".to_string();
                        addon.id = format!("github:{}", entry.full_name);
                        addon.repo = Some(entry.full_name.clone());
                        if entry.wago_id.is_some() {
                            addon.wago_slug = entry.wago_id.clone();
                        }
                        if entry.wowi_id.is_some() {
                            addon.wowi_id = entry.wowi_id.clone();
                        }
                        addon.managed = true;
                        addon.last_check_error = None;
                        was_rematched = true;
                    }
                } else if let Some(wid) = &toc_wago_id {
                    // 2c. Direct X-Wago-ID from local `.toc`
                    if let Ok(wago_det) =
                        sources::fetch_wago_details(&app_state, wid, Some(flavor.as_str())).await
                    {
                        let real_slug = wago_det.id.trim_start_matches("wago:").to_string();
                        addon.source = "wago".to_string();
                        addon.id = wago_det.id;
                        addon.wago_slug = Some(real_slug);
                        addon.repo = None;
                        addon.managed = true;
                        addon.last_check_error = None;
                        if wago_det.download_url.is_some() {
                            addon.download_url = wago_det.download_url;
                        }
                        if wago_det.latest_version.is_some() {
                            addon.latest_version = wago_det.latest_version;
                        }
                        if addon.image_url.is_none() && wago_det.image_url.is_some() {
                            addon.image_url = wago_det.image_url;
                            thumb_backfilled = true;
                        }
                        was_rematched = true;
                    }
                } else if let Some(wowi) = &toc_wowi_id {
                    // 2d. Direct X-WoWI-ID from local `.toc`
                    let clean_wowi = wowi.trim();
                    if !clean_wowi.is_empty() && clean_wowi != "0" {
                        addon.source = "wowi".to_string();
                        addon.id = format!("wowi:{}", clean_wowi);
                        addon.wowi_id = Some(clean_wowi.to_string());
                        addon.repo = None;
                        addon.wago_slug = None;
                        addon.managed = true;
                        addon.last_check_error = None;
                        was_rematched = true;
                    }
                }

                // 2e. Exact title/slug search on Wago (for broken legacy slugs or unmatched addons)
                if !was_rematched {
                    let target_key = normalize_match_key(&addon.name);
                    let folder_key = normalize_match_key(primary_folder);
                    if let Ok(results) = sources::browse_wago(
                        &app_state,
                        1,
                        Some(addon.name.clone()),
                        None,
                        Some(flavor.as_str()),
                    )
                    .await
                    {
                        if let Some(exact) = results.into_iter().find(|r| {
                            let rk = normalize_match_key(&r.name);
                            let sk = normalize_match_key(&r.slug);
                            (!target_key.is_empty() && (rk == target_key || sk == target_key))
                                || (!folder_key.is_empty() && (rk == folder_key || sk == folder_key))
                        }) {
                            if let Ok(wago_det) = sources::fetch_wago_details(
                                &app_state,
                                &exact.slug,
                                Some(flavor.as_str()),
                            )
                            .await
                            {
                                if wago_det.download_url.is_some() {
                                    let real_slug =
                                        wago_det.id.trim_start_matches("wago:").to_string();
                                    addon.source = "wago".to_string();
                                    addon.id = wago_det.id;
                                    addon.wago_slug = Some(real_slug);
                                    addon.repo = None;
                                    addon.managed = true;
                                    addon.last_check_error = None;
                                    addon.latest_version = wago_det.latest_version;
                                    addon.download_url = wago_det.download_url;
                                    if addon.image_url.is_none() {
                                        let img = wago_det.image_url.or(exact.image_url);
                                        if img.is_some() {
                                            addon.image_url = img;
                                            thumb_backfilled = true;
                                        }
                                    }
                                    was_rematched = true;
                                }
                            }
                        }
                    }
                }

                // 2f. Exact title match in WoWInterface filelist cache
                if !was_rematched {
                    let target_key = normalize_match_key(&addon.name);
                    let folder_key = normalize_match_key(primary_folder);
                    if let Some(wowi_item) = wowi_items.iter().find(|item| {
                        sources::wowi_supports_flavor(&item.game_versions, &flavor)
                            && ({
                                let tk = normalize_match_key(&item.title);
                                (!target_key.is_empty() && tk == target_key)
                                    || (!folder_key.is_empty() && tk == folder_key)
                            })
                    }) {
                        addon.source = "wowi".to_string();
                        addon.id = format!("wowi:{}", wowi_item.id);
                        addon.wowi_id = Some(wowi_item.id.to_string());
                        addon.repo = None;
                        addon.wago_slug = None;
                        addon.managed = true;
                        addon.last_check_error = None;
                        was_rematched = true;
                    }
                }

                // If it was a broken legacy Wago slug and couldn't be rematched anywhere,
                // demote to unmanaged local so it stops causing 404 errors every update check.
                if !was_rematched && (wago_broken || (has_broken_error && addon.source == "wago")) {
                    addon.source = "local".to_string();
                    addon.wago_slug = None;
                    addon.managed = false;
                    addon.has_update = false;
                }
            }

            // Step 3: Backfill missing thumbnail for managed addons (Wago & GitHub)
            if addon.image_url.is_none() && addon.source != "local" {
                let target_key = normalize_match_key(&addon.name);
                if let Some(wslug) = addon.wago_slug.clone().or(toc_wago_id) {
                    if let Ok(det) =
                        sources::fetch_wago_details(&app_state, &wslug, Some(flavor.as_str()))
                            .await
                    {
                        if let Some(img) = det.image_url {
                            addon.image_url = Some(img);
                            thumb_backfilled = true;
                        }
                    }
                }
                if addon.image_url.is_none() && !target_key.is_empty() {
                    if let Ok(results) = sources::browse_wago(
                        &app_state,
                        1,
                        Some(addon.name.clone()),
                        None,
                        Some(flavor.as_str()),
                    )
                    .await
                    {
                        if let Some(exact) = results.into_iter().find(|r| {
                            let rk = normalize_match_key(&r.name);
                            let sk = normalize_match_key(&r.slug);
                            (rk == target_key || sk == target_key) && r.image_url.is_some()
                        }) {
                            addon.image_url = exact.image_url;
                            thumb_backfilled = true;
                        }
                    }
                }
                // Fallback for GitHub addons: owner avatar URL (zero API rate-limit cost)
                if addon.image_url.is_none() && addon.source == "github" {
                    if let Some(repo) = &addon.repo {
                        if let Some(avatar) = sources::github_avatar_url(repo) {
                            addon.image_url = Some(avatar);
                            thumb_backfilled = true;
                        }
                    }
                }
            }

            // Suppress unused variable warning for toc_tukui_id if not needed beyond above
            let _ = toc_tukui_id;

            (idx, addon, was_rematched, thumb_backfilled)
        });
    }

    let mut indexed: Vec<(usize, Addon)> = Vec::new();
    let mut rematched = 0usize;
    let mut thumbnails_backfilled = 0usize;

    while let Some(res) = join_set.join_next().await {
        if let Ok((idx, addon, did_rematch, did_thumb)) = res {
            if did_rematch {
                rematched += 1;
            }
            if did_thumb {
                thumbnails_backfilled += 1;
            }
            indexed.push((idx, addon));
        }
    }

    indexed.sort_by_key(|(idx, _)| *idx);

    // Deduplicate by id after rematching
    let mut deduped: Vec<Addon> = Vec::new();
    let mut seen_ids = std::collections::HashSet::new();
    for (_, a) in indexed {
        if seen_ids.insert(a.id.clone()) {
            deduped.push(a);
        }
    }

    let total = deduped.len();
    let still_unmatched = deduped
        .iter()
        .filter(|a| !a.managed || a.source == "local")
        .count();

    let _guard = state.vault_lock.lock().await;
    config::save_addons_for_flavor(active_flavor, &deduped)?;

    Ok(RematchSummary {
        addons: deduped,
        total,
        rematched,
        thumbnails_backfilled,
        still_unmatched,
    })
}

#[tauri::command]
async fn adopt_addon(
    state: tauri::State<'_, Arc<AppState>>,
    addon_id: String,
    managed: bool,
) -> Result<Addon, String> {
    let _guard = state.vault_lock.lock().await;
    let settings = config::load_settings();
    let active_flavor = config::normalize_flavor_id(settings.game_flavor.as_deref());
    let active_wow_path = config::resolve_active_wow_path(&settings);
    let mut addons = config::load_addons_for_flavor(active_flavor);
    let idx = addons
        .iter()
        .position(|a| a.id == addon_id)
        .ok_or_else(|| "Addon not found.".to_string())?;

    addons[idx].managed = managed;
    if !managed {
        addons[idx].has_update = false;
    } else if !active_wow_path.trim().is_empty() && !addons[idx].folders.is_empty() {
        let p = std::path::Path::new(active_wow_path.trim());
        let addons_dir = if p.ends_with("AddOns") {
            p.to_path_buf()
        } else {
            p.join("Interface").join("AddOns")
        };
        if let Some(fp) = scanner::compute_addon_fingerprint(
            &addons_dir,
            &addons[idx].folders,
            Some(active_flavor),
        ) {
            addons[idx].fingerprint = Some(fp);
        }
    }
    config::save_addons_for_flavor(active_flavor, &addons)?;
    Ok(addons[idx].clone())
}

#[tauri::command]
async fn toggle_addon_hidden(
    state: tauri::State<'_, Arc<AppState>>,
    addon_id: String,
    hidden: bool,
) -> Result<Addon, String> {
    let _guard = state.vault_lock.lock().await;
    let settings = config::load_settings();
    let active_flavor = config::normalize_flavor_id(settings.game_flavor.as_deref());
    let mut addons = config::load_addons_for_flavor(active_flavor);
    let idx = addons
        .iter()
        .position(|a| a.id == addon_id)
        .ok_or_else(|| "Addon not found.".to_string())?;

    addons[idx].hidden = hidden;
    config::save_addons_for_flavor(active_flavor, &addons)?;
    Ok(addons[idx].clone())
}

#[tauri::command]
async fn delete_addon(
    state: tauri::State<'_, Arc<AppState>>,
    addon_id: String,
) -> Result<(), String> {
    let _guard = state.vault_lock.lock().await;
    let settings = config::load_settings();
    let active_flavor = config::normalize_flavor_id(settings.game_flavor.as_deref());
    let active_wow_path = config::resolve_active_wow_path(&settings);
    let mut addons = config::load_addons_for_flavor(active_flavor);

    if let Some(idx) = addons.iter().position(|a| a.id == addon_id) {
        let addon = &addons[idx];
        if !active_wow_path.trim().is_empty() {
            let _ = installer::delete_addon_files(addon, &active_wow_path);
        }
        addons.remove(idx);
        config::save_addons_for_flavor(active_flavor, &addons)?;
    }

    Ok(())
}

#[tauri::command]
fn open_addons_folder(app: tauri::AppHandle) -> Result<(), String> {
    let settings = config::load_settings();
    let active_wow_path = config::resolve_active_wow_path(&settings);
    if active_wow_path.trim().is_empty() {
        return Err("WoW path is not configured for the active flavor.".to_string());
    }

    let p = std::path::Path::new(&active_wow_path);
    let target = if p.ends_with("AddOns") {
        p.to_path_buf()
    } else {
        p.join("Interface").join("AddOns")
    };

    app.opener()
        .open_path(target.to_string_lossy().to_string(), None::<&str>)
        .map_err(|e| format!("Failed to open AddOns folder: {}", e))?;

    Ok(())
}

#[tauri::command]
fn open_addon_folder(app: tauri::AppHandle, addon_id: String) -> Result<(), String> {
    let settings = config::load_settings();
    let active_flavor = config::normalize_flavor_id(settings.game_flavor.as_deref());
    let active_wow_path = config::resolve_active_wow_path(&settings);
    if active_wow_path.trim().is_empty() {
        return Err("WoW path is not configured for the active flavor.".to_string());
    }

    let addons = config::load_addons_for_flavor(active_flavor);
    let addon = addons
        .iter()
        .find(|a| a.id == addon_id)
        .ok_or_else(|| "Addon not found.".to_string())?;

    let p = std::path::Path::new(&active_wow_path);
    let base_dir = if p.ends_with("AddOns") {
        p.to_path_buf()
    } else {
        p.join("Interface").join("AddOns")
    };

    let target = if let Some(first_folder) = addon.folders.first() {
        let specific = base_dir.join(first_folder);
        if specific.exists() {
            specific
        } else {
            base_dir
        }
    } else {
        base_dir
    };

    app.opener()
        .open_path(target.to_string_lossy().to_string(), None::<&str>)
        .map_err(|e| format!("Failed to open addon folder: {}", e))?;

    Ok(())
}

#[tauri::command]
fn delete_addon_saved_variables(addon_id: String) -> Result<u32, String> {
    let settings = config::load_settings();
    let active_flavor = config::normalize_flavor_id(settings.game_flavor.as_deref());
    let active_wow_path = config::resolve_active_wow_path(&settings);
    if active_wow_path.trim().is_empty() {
        return Err("WoW path is not configured for the active flavor.".to_string());
    }

    let addons = config::load_addons_for_flavor(active_flavor);
    let addon = addons
        .iter()
        .find(|a| a.id == addon_id)
        .ok_or_else(|| "Addon not found.".to_string())?;

    let wtf_dir = std::path::Path::new(&active_wow_path).join("WTF");
    if !wtf_dir.exists() {
        return Ok(0);
    }

    let mut targets: std::collections::HashSet<String> = addon.folders.iter().cloned().collect();
    let clean_name: String = addon
        .name
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    if !clean_name.is_empty() {
        targets.insert(clean_name);
    }

    let mut deleted_count = 0;
    recursive_clean_saved_vars(&wtf_dir, &targets, &mut deleted_count);
    Ok(deleted_count)
}

fn recursive_clean_saved_vars(
    dir: &std::path::Path,
    targets: &std::collections::HashSet<String>,
    count: &mut u32,
) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.filter_map(|e| e.ok()) {
            let path = entry.path();
            if path.is_dir() {
                recursive_clean_saved_vars(&path, targets, count);
            } else if path.is_file() {
                if let Some(file_name) = path.file_name().and_then(|n| n.to_str()) {
                    for target in targets {
                        let lua_match = format!("{}.lua", target);
                        let bak_match = format!("{}.lua.bak", target);
                        if file_name.eq_ignore_ascii_case(&lua_match)
                            || file_name.eq_ignore_ascii_case(&bak_match)
                        {
                            if std::fs::remove_file(&path).is_ok() {
                                *count += 1;
                            }
                            break;
                        }
                    }
                }
            }
        }
    }
}

#[tauri::command]
async fn toggle_addon_ignore(
    state: tauri::State<'_, Arc<AppState>>,
    addon_id: String,
    ignore: bool,
) -> Result<Addon, String> {
    let _guard = state.vault_lock.lock().await;
    let settings = config::load_settings();
    let active_flavor = config::normalize_flavor_id(settings.game_flavor.as_deref());
    let mut addons = config::load_addons_for_flavor(active_flavor);
    let idx = addons
        .iter()
        .position(|a| a.id == addon_id)
        .ok_or_else(|| "Addon not found.".to_string())?;

    addons[idx].ignored = Some(ignore);
    if ignore {
        addons[idx].has_update = false;
    }
    config::save_addons_for_flavor(active_flavor, &addons)?;
    Ok(addons[idx].clone())
}

#[tauri::command]
async fn set_addon_release_channel(
    state: tauri::State<'_, Arc<AppState>>,
    addon_id: String,
    channel: String,
) -> Result<Addon, String> {
    let _guard = state.vault_lock.lock().await;
    let settings = config::load_settings();
    let active_flavor = config::normalize_flavor_id(settings.game_flavor.as_deref());
    let mut addons = config::load_addons_for_flavor(active_flavor);
    let idx = addons
        .iter()
        .position(|a| a.id == addon_id)
        .ok_or_else(|| "Addon not found.".to_string())?;

    addons[idx].release_channel = Some(channel);
    config::save_addons_for_flavor(active_flavor, &addons)?;
    Ok(addons[idx].clone())
}

#[tauri::command]
async fn check_app_update(
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<Option<AppUpdateInfo>, String> {
    let settings = {
        let _guard = state.vault_lock.lock().await;
        config::load_settings()
    };
    let current_version = env!("CARGO_PKG_VERSION").to_string();
    let url = "https://api.github.com/repos/TPower-Kerito/wow-addon-vault/releases/latest";

    let json = match sources::github_get_json(state.inner(), url, settings.github_token.as_deref())
        .await
    {
        Ok((_, Some(j))) => j,
        _ => return Ok(None),
    };

    let tag_name = json["tag_name"]
        .as_str()
        .unwrap_or("")
        .trim_start_matches('v')
        .to_string();

    if tag_name.is_empty() {
        return Ok(None);
    }

    if is_version_newer(Some(&current_version), Some(&tag_name)) {
        let release_notes = json["body"].as_str().map(|s| s.to_string());
        let html_url = json["html_url"]
            .as_str()
            .unwrap_or("https://github.com/TPower-Kerito/wow-addon-vault/releases")
            .to_string();

        let mut download_url = None;
        if let Some(assets) = json["assets"].as_array() {
            // First look for Setup installer
            for asset in assets {
                let name = asset["name"].as_str().unwrap_or("").to_lowercase();
                if name.contains("setup") && name.ends_with(".exe") {
                    download_url = asset["browser_download_url"].as_str().map(|s| s.to_string());
                    break;
                }
            }
            // Fallback to any .exe asset
            if download_url.is_none() {
                for asset in assets {
                    let name = asset["name"].as_str().unwrap_or("").to_lowercase();
                    if name.ends_with(".exe") {
                        download_url = asset["browser_download_url"].as_str().map(|s| s.to_string());
                        break;
                    }
                }
            }
        }

        return Ok(Some(AppUpdateInfo {
            current_version,
            latest_version: tag_name,
            release_notes,
            download_url,
            html_url,
        }));
    }

    Ok(None)
}

#[tauri::command]
#[allow(unreachable_code)]
async fn install_app_update(
    state: tauri::State<'_, Arc<AppState>>,
    download_url: Option<String>,
) -> Result<(), String> {
    let url = download_url.ok_or_else(|| "No update download URL available.".to_string())?;

    let res = state
        .http
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("Failed to connect to download server: {}", e))?;

    if !res.status().is_success() {
        return Err(format!("Download failed with status: {}", res.status()));
    }

    let bytes = res
        .bytes()
        .await
        .map_err(|e| format!("Failed to read update data: {}", e))?;

    if bytes.is_empty() {
        return Err("Downloaded update file was empty.".to_string());
    }

    let current_exe = std::env::current_exe().map_err(|e| format!("Cannot locate current executable: {}", e))?;
    let is_setup = url.to_lowercase().contains("setup");

    if is_setup {
        // Save installer into %TEMP%
        let temp_dir = std::env::temp_dir();
        let installer_path = temp_dir.join("WoW-Addon-Vault-Update-Setup.exe");
        tokio::fs::write(&installer_path, &bytes)
            .await
            .map_err(|e| format!("Failed to write installer file: {}", e))?;

        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            let _ = std::process::Command::new("cmd")
                .args(["/C", "start", "", installer_path.to_str().unwrap_or("")])
                .creation_flags(0x08000000) // CREATE_NO_WINDOW
                .spawn();

            std::process::exit(0);
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = std::process::Command::new(&installer_path).spawn();
            std::process::exit(0);
        }
    } else {
        // Portable executable in-place replacement
        let old_exe = current_exe.with_extension("exe.old");
        let _ = tokio::fs::remove_file(&old_exe).await;

        tokio::fs::rename(&current_exe, &old_exe)
            .await
            .map_err(|e| format!("Failed to prepare update: {}", e))?;

        if let Err(e) = tokio::fs::write(&current_exe, &bytes).await {
            let _ = tokio::fs::rename(&old_exe, &current_exe).await;
            return Err(format!("Failed to write new executable: {}", e));
        }

        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            let _ = std::process::Command::new("cmd")
                .args(["/C", "start", "", current_exe.to_str().unwrap_or("")])
                .creation_flags(0x08000000)
                .spawn();

            std::process::exit(0);
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = std::process::Command::new(&current_exe).spawn();
            std::process::exit(0);
        }
    }

    Ok(())
}

pub fn validate_external_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("URL cannot be empty.".to_string());
    }
    let parsed = url::Url::parse(trimmed).map_err(|_| "Invalid URL format.".to_string())?;
    match parsed.scheme() {
        "http" | "https" => Ok(parsed.to_string()),
        scheme => Err(format!(
            "Blocked unsafe URL scheme '{}': only http:// and https:// are allowed.",
            scheme
        )),
    }
}

#[tauri::command]
fn open_external_url(app: tauri::AppHandle, url: String) -> Result<(), String> {
    let validated = validate_external_url(&url)?;
    app.opener()
        .open_url(&validated, None::<&str>)
        .map_err(|e| format!("Failed to open URL: {}", e))?;
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Clean up any leftover .exe.old from previous in-place update
    if let Ok(current_exe) = std::env::current_exe() {
        let old_exe = current_exe.with_extension("exe.old");
        if old_exe.exists() {
            let _ = std::fs::remove_file(old_exe);
        }
    }

    tauri::Builder::default()
        .manage(Arc::new(AppState::new()))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(
            tauri_plugin_log::Builder::default()
                .level(log::LevelFilter::Info)
                .build(),
        )
        .invoke_handler(tauri::generate_handler![
            get_settings,
            save_settings,
            get_detected_flavors,
            auto_detect_wow_path,
            get_github_rate_limit,
            get_addons,
            scan_disk_addons,
            import_scanned_addons,
            browse_addons,
            get_addon_details,
            add_addon_from_github,
            add_addon_from_wago,
            add_addon_from_tukui,
            add_addon_from_wowi,
            link_addon_source,
            install_specific_version,
            install_or_update,
            check_all_updates,
            rematch_addon_sources,
            adopt_addon,
            toggle_addon_hidden,
            delete_addon,
            open_addons_folder,
            open_addon_folder,
            delete_addon_saved_variables,
            toggle_addon_ignore,
            set_addon_release_channel,
            check_app_update,
            install_app_update,
            open_external_url,
        ])
        .run(tauri::generate_context!())
        .expect("error while building tauri application");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_version_newer() {
        // Standard increments
        assert!(is_version_newer(Some("1.0.0"), Some("1.0.1")));
        assert!(is_version_newer(Some("1.0"), Some("1.0.1")));
        assert!(is_version_newer(Some("v1.0.0"), Some("v1.0.1")));
        assert!(is_version_newer(Some("1.2"), Some("1.2.1")));

        // Downgrades / older versions
        assert!(!is_version_newer(Some("1.0.1"), Some("1.0.0")));
        assert!(!is_version_newer(Some("1.2.1"), Some("1.2")));

        // Exact / equivalent versions
        assert!(!is_version_newer(Some("1.0.0"), Some("1.0.0")));
        assert!(!is_version_newer(Some("v1.0.0"), Some("1.0.0")));
        assert!(!is_version_newer(Some("1.2"), Some("1.2.0")));
        assert!(!is_version_newer(Some("1.2.0"), Some("1.2")));

        // Retail suffix / Flavor tag equality
        assert!(!is_version_newer(Some("Plater-v661-Retail"), Some("Plater-v661")));
        assert!(is_version_newer(Some("Plater-v661"), Some("Plater-v662")));
        assert!(!is_version_newer(Some("10.2.7-retail"), Some("10.2.7")));

        // Missing / empty values
        assert!(is_version_newer(None, Some("1.0.0")));
        assert!(is_version_newer(Some(""), Some("1.0.0")));
        assert!(!is_version_newer(Some("1.0.0"), None));
        assert!(!is_version_newer(Some("1.0.0"), Some("")));
        assert!(!is_version_newer(Some("1.0.0"), Some("-")));
        assert!(!is_version_newer(Some("1.0.0"), Some("none")));
    }

    #[test]
    fn test_catalogue_parsing_and_lookup() {
        let csv_data = "id,name,full_name,url,description,last_updated,flavors,curse_id,wago_id,wowi_id,has_release_json,last_seen\n\
78367104,Decursive,2072/Decursive,https://github.com/2072/Decursive,Decursive addon,2026-09-07,mainline,2154,,,True,2026-09-18\n\
144394027,HandyNotes_MoleMachine,AcidWeb/HandyNotes_MoleMachine,https://github.com/AcidWeb/HandyNotes_MoleMachine,Display mole machines,2026-04-22,mainline,,baNDD4No,24766,True,2026-09-18";

        let entries = sources::parse_catalogue_csv(csv_data);
        assert_eq!(entries.len(), 2);

        let index = sources::CatalogueIndex::build(&entries);

        // Lookup by curse_id
        let found_curse = index.lookup(Some("2154"), None, "RandomFolder");
        assert!(found_curse.is_some());
        assert_eq!(found_curse.unwrap().full_name, "2072/Decursive");

        // Lookup by wago_id
        let found_wago = index.lookup(None, Some("baNDD4No"), "RandomFolder");
        assert!(found_wago.is_some());
        assert_eq!(found_wago.unwrap().full_name, "AcidWeb/HandyNotes_MoleMachine");

        // Lookup by folder name
        let found_name = index.lookup(None, None, "Decursive");
        assert!(found_name.is_some());
        assert_eq!(found_name.unwrap().full_name, "2072/Decursive");
    }

    #[test]
    fn test_convert_scanned_with_catalogue_and_deduplication() {
        let csv_data = "id,name,full_name,url,description,last_updated,flavors,curse_id,wago_id,wowi_id,has_release_json,last_seen\n\
78367104,Decursive,2072/Decursive,https://github.com/2072/Decursive,Decursive addon,2026-09-07,mainline,2154,,,True,2026-09-18";
        let entries = sources::parse_catalogue_csv(csv_data);
        let index = sources::CatalogueIndex::build(&entries);

        let scanned = vec![
            ScannedAddon {
                folder_name: "Decursive".to_string(),
                folders: vec!["Decursive".to_string()],
                title: "Decursive".to_string(),
                version: "2.7.9".to_string(),
                author: "2072".to_string(),
                notes: None,
                wago_id: None,
                curse_id: Some("2154".to_string()),
                wowi_id: None,
                tukui_id: None,
                interface_versions: vec!["110105".to_string()],
                fingerprint: None,
            },
            ScannedAddon {
                folder_name: "ElvUI".to_string(),
                folders: vec!["ElvUI".to_string(), "ElvUI_Libraries".to_string(), "ElvUI_Options".to_string()],
                title: "ElvUI".to_string(),
                version: "16.00".to_string(),
                author: "Elv".to_string(),
                notes: None,
                wago_id: None,
                curse_id: None,
                wowi_id: None,
                tukui_id: None,
                interface_versions: vec!["110105".to_string()],
                fingerprint: None,
            },
        ];

        let addons = scanner::convert_scanned_to_addons_with_catalogue(scanned, Some(&index));
        assert_eq!(addons.len(), 2);

        let decursive = addons.iter().find(|a| a.name == "Decursive").unwrap();
        assert_eq!(decursive.source, "github");
        assert_eq!(decursive.id, "github:2072/Decursive");
        assert_eq!(decursive.repo.as_deref(), Some("2072/Decursive"));

        let elvui = addons.iter().find(|a| a.name == "ElvUI").unwrap();
        assert_eq!(elvui.source, "tukui");
        assert_eq!(elvui.id, "tukui:elvui");
        assert_eq!(elvui.folders.len(), 3);
    }

    #[test]
    fn test_parse_github_repo_variants() {
        // Valid shorthands & URLs
        assert_eq!(sources::parse_github_repo("WeakAuras/WeakAuras2").unwrap(), "WeakAuras/WeakAuras2");
        assert_eq!(sources::parse_github_repo("WeakAuras/WeakAuras2.git").unwrap(), "WeakAuras/WeakAuras2");
        assert_eq!(sources::parse_github_repo("github:BigWigsMods/BigWigs").unwrap(), "BigWigsMods/BigWigs");
        assert_eq!(
            sources::parse_github_repo("https://github.com/DeadlyBossMods/DBM-Retail").unwrap(),
            "DeadlyBossMods/DBM-Retail"
        );
        assert_eq!(
            sources::parse_github_repo("http://github.com/owner/my.addon/").unwrap(),
            "owner/my.addon"
        );
        assert_eq!(
            sources::parse_github_repo("https://www.github.com/owner/repo/releases/tag/v1.2.3").unwrap(),
            "owner/repo"
        );
        assert_eq!(
            sources::parse_github_repo("https://github.com/owner/repo/tree/main?tab=readme#top").unwrap(),
            "owner/repo"
        );
        assert_eq!(
            sources::parse_github_repo("github.com/owner/repo/releases").unwrap(),
            "owner/repo"
        );
        assert_eq!(
            sources::parse_github_repo("www.github.com/owner/repo.git").unwrap(),
            "owner/repo"
        );

        // Invalid inputs
        assert!(sources::parse_github_repo("").is_err());
        assert!(sources::parse_github_repo("only-owner").is_err());
        assert!(sources::parse_github_repo("https://gitlab.com/owner/repo").is_err());
        assert!(sources::parse_github_repo("https://github.com/only-owner").is_err());
        assert!(sources::parse_github_repo("../evil").is_err());
    }

    #[test]
    fn test_github_etag_cache_persistence() {
        use std::collections::HashMap;
        use crate::models::GitHubEtagEntry;

        let tmp_dir = std::env::temp_dir().join(format!("wow_vault_etag_test_{}", std::process::id()));
        let cache_file = tmp_dir.join("github_etag_cache.json");

        let mut cache = HashMap::new();
        let url = "https://api.github.com/repos/WeakAuras/WeakAuras2/releases/latest".to_string();
        cache.insert(
            url.clone(),
            GitHubEtagEntry {
                etag: "W/\"abc123\"".to_string(),
                body: serde_json::json!({ "tag_name": "5.19.0" }),
                updated_at: 1700000000,
            },
        );

        config::save_github_etag_cache_to(&cache_file, &cache).unwrap();
        let loaded = config::load_github_etag_cache_from(&cache_file);

        assert_eq!(loaded.len(), 1);
        let entry = loaded.get(&url).unwrap();
        assert_eq!(entry.etag, "W/\"abc123\"");
        assert_eq!(entry.body["tag_name"].as_str(), Some("5.19.0"));
        assert_eq!(entry.updated_at, 1700000000);

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn test_release_channel_and_release_json_matching() {
        let releases = vec![
            serde_json::json!({ "tag_name": "v2.0.0-draft", "draft": true, "prerelease": false }),
            serde_json::json!({ "tag_name": "v2.0.0-alpha.1", "draft": false, "prerelease": true }),
            serde_json::json!({ "tag_name": "v2.0.0-beta.1", "draft": false, "prerelease": true }),
            serde_json::json!({ "tag_name": "v1.9.0", "draft": false, "prerelease": false }),
        ];

        assert_eq!(
            sources::select_release_for_channel(&releases, Some("release"))
                .unwrap()["tag_name"]
                .as_str(),
            Some("v1.9.0")
        );
        assert_eq!(
            sources::select_release_for_channel(&releases, Some("beta"))
                .unwrap()["tag_name"]
                .as_str(),
            Some("v2.0.0-beta.1")
        );
        assert_eq!(
            sources::select_release_for_channel(&releases, Some("alpha"))
                .unwrap()["tag_name"]
                .as_str(),
            Some("v2.0.0-alpha.1")
        );

        let release_meta = serde_json::json!({
            "releases": [
                {
                    "filename": "MyAddon-v1.0-nolib.zip",
                    "nolib": true,
                    "metadata": [{ "flavor": "mainline", "interface": 110105 }]
                },
                {
                    "filename": "MyAddon-v1.0.zip",
                    "nolib": false,
                    "metadata": [{ "flavor": "mainline", "interface": 110105 }]
                },
                {
                    "filename": "MyAddon-v1.0-forever.zip",
                    "nolib": false,
                    "metadata": [{ "flavor": "forever", "interface": 16001 }]
                }
            ]
        });

        let zip_assets = vec![
            ("myaddon-v1.0-nolib.zip".to_string(), "https://dl/nolib.zip".to_string()),
            ("myaddon-v1.0.zip".to_string(), "https://dl/retail.zip".to_string()),
            ("myaddon-v1.0-forever.zip".to_string(), "https://dl/forever.zip".to_string()),
        ];

        assert_eq!(
            sources::match_release_json_asset(&release_meta, &zip_assets, "retail").as_deref(),
            Some("https://dl/retail.zip")
        );
        assert_eq!(
            sources::match_release_json_asset(&release_meta, &zip_assets, "forever").as_deref(),
            Some("https://dl/forever.zip")
        );
    }

    #[tokio::test]
    async fn test_rate_limit_header_parsing() {
        let state = AppState::new();
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("x-ratelimit-remaining", "4982".parse().unwrap());
        headers.insert("x-ratelimit-limit", "5000".parse().unwrap());
        headers.insert("x-ratelimit-reset", "1799999999".parse().unwrap());

        state.update_rate_limit(&headers, true).await;
        let rl = state.get_rate_limit().await;
        assert_eq!(rl.remaining, Some(4982));
        assert_eq!(rl.limit, Some(5000));
        assert_eq!(rl.reset_at, Some(1799999999));
        assert!(rl.authenticated);
    }

    fn build_test_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        use std::io::Write;
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            let opts = zip::write::SimpleFileOptions::default();
            for (name, data) in entries {
                writer.start_file(*name, opts).unwrap();
                writer.write_all(data).unwrap();
            }
            writer.finish().unwrap();
        }
        cursor.into_inner()
    }

    #[test]
    fn test_zip_slip_rejection() {
        let tmp = std::env::temp_dir().join(format!("wow_vault_zipslip_{}", std::process::id()));
        let addons_dir = tmp.join("Interface").join("AddOns");
        std::fs::create_dir_all(&addons_dir).unwrap();

        let malicious_zip = build_test_zip(&[
            ("MyAddon/MyAddon.toc", b"## Title: Safe\n"),
            ("../evil.lua", b"print('pwned')"),
        ]);

        let res = installer::extract_and_install_zip_bytes(
            &malicious_zip,
            &addons_dir,
            &[],
            Some("retail"),
        );
        assert!(res.is_err());
        assert!(res.unwrap_err().contains("Zip Slip"));
        assert!(!tmp.join("Interface").join("evil.lua").exists());
        assert!(!addons_dir.join("MyAddon").exists());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_github_single_addon_zipball_rename() {
        let tmp = std::env::temp_dir().join(format!("wow_vault_zipball_{}", std::process::id()));
        let addons_dir = tmp.join("Interface").join("AddOns");
        std::fs::create_dir_all(&addons_dir).unwrap();

        let zip_bytes = build_test_zip(&[
            (
                "Author-MyCoolAddon-a1b2c3d/MyCoolAddon.toc",
                b"## Interface: 110105\n## Title: |cFF00FF00My Cool Addon|r\n## Version: @project-version@\n",
            ),
            ("Author-MyCoolAddon-a1b2c3d/Core.lua", b"local x = 1"),
        ]);

        let res = installer::extract_and_install_zip_bytes(
            &zip_bytes,
            &addons_dir,
            &[],
            Some("retail"),
        )
        .unwrap();

        assert_eq!(res.folders, vec!["MyCoolAddon".to_string()]);
        assert_eq!(res.interface_versions, vec!["110105".to_string()]);
        assert_eq!(res.toc_title.as_deref(), Some("My Cool Addon"));
        assert!(addons_dir.join("MyCoolAddon").join("MyCoolAddon.toc").exists());
        assert!(!addons_dir.join("Author-MyCoolAddon-a1b2c3d").exists());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_nested_path_flattening_and_junk_filtering() {
        let tmp = std::env::temp_dir().join(format!("wow_vault_nested_{}", std::process::id()));
        let addons_dir = tmp.join("Interface").join("AddOns");
        std::fs::create_dir_all(&addons_dir).unwrap();

        let zip_bytes = build_test_zip(&[
            ("repo-main/README.md", b"# Readme"),
            ("repo-main/LICENSE", b"MIT"),
            ("repo-main/.github/workflows/ci.yml", b"name: ci"),
            (
                "repo-main/Interface/AddOns/SuiteCore/SuiteCore.toc",
                b"## Interface: 110105, 16001\n## Title: Suite Core\n",
            ),
            (
                "repo-main/Interface/AddOns/SuiteCore/Libs/LibStub/LibStub.toc",
                b"## Title: LibStub\n",
            ),
            (
                "repo-main/Interface/AddOns/SuiteOptions/SuiteOptions.toc",
                b"## Title: Suite Options\n## X-Part-Of: SuiteCore\n",
            ),
        ]);

        let res = installer::extract_and_install_zip_bytes(
            &zip_bytes,
            &addons_dir,
            &[],
            Some("retail"),
        )
        .unwrap();

        assert_eq!(
            res.folders,
            vec!["SuiteCore".to_string(), "SuiteOptions".to_string()]
        );
        // Embedded LibStub must stay inside SuiteCore/Libs, NOT hoisted to AddOns/LibStub
        assert!(!addons_dir.join("LibStub").exists());
        assert!(addons_dir.join("SuiteCore").join("Libs").join("LibStub").join("LibStub.toc").exists());
        // Root repo junk must NOT pollute Interface/AddOns
        assert!(!addons_dir.join("README.md").exists());
        assert!(!addons_dir.join("LICENSE").exists());
        assert!(!addons_dir.join(".github").exists());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_transactional_safety_preserves_existing_addon_on_bad_zip() {
        let tmp = std::env::temp_dir().join(format!("wow_vault_tx_{}", std::process::id()));
        let addons_dir = tmp.join("Interface").join("AddOns");
        let existing_dir = addons_dir.join("ExistingAddon");
        std::fs::create_dir_all(&existing_dir).unwrap();
        std::fs::write(existing_dir.join("ExistingAddon.toc"), "## Title: Existing\n").unwrap();

        // 1. Corrupt bytes
        let res1 = installer::extract_and_install_zip_bytes(
            b"not-a-valid-zip",
            &addons_dir,
            &["ExistingAddon".to_string()],
            Some("retail"),
        );
        assert!(res1.is_err());
        assert!(existing_dir.join("ExistingAddon.toc").exists());

        // 2. Valid zip with no `.toc` file
        let no_toc_zip = build_test_zip(&[("README.md", b"hello")]);
        let res2 = installer::extract_and_install_zip_bytes(
            &no_toc_zip,
            &addons_dir,
            &["ExistingAddon".to_string()],
            Some("retail"),
        );
        assert!(res2.is_err());
        assert!(existing_dir.join("ExistingAddon.toc").exists());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_toc_parser_bom_latin1_multi_interface_and_escapes() {
        // UTF-8 BOM + Latin-1 byte (0xE9 = 'é') + multi-interface + modern escapes + metadata IDs
        let mut raw: Vec<u8> = vec![0xEF, 0xBB, 0xBF];
        raw.extend_from_slice(b"## Interface: 110105, 110107\n");
        raw.extend_from_slice(b"## Interface-Forever: 16001\n");
        raw.extend_from_slice(b"## Title: |TInterface\\Icons\\INV_Misc_Bag_08:16|t |cnGOLD_FONT_COLOR:Super|r |cFF00FF00Addon|r |Aatlas:16:16|a\n");
        raw.extend_from_slice(b"## Author: Ren");
        raw.push(0xE9); // non-UTF-8 Latin-1 byte
        raw.extend_from_slice(b"\n");
        raw.extend_from_slice(b"## Version: 3.4.5\n");
        raw.extend_from_slice(b"## X-WoWI-ID: 24766\n");
        raw.extend_from_slice(b"## X-Tukui-ProjectID: 42\n");
        raw.extend_from_slice(b"## X-Wago-ID: baNDD4No\n");
        raw.extend_from_slice(b"## X-Part-Of: ParentAddon\n");
        raw.extend_from_slice(b"## Dependencies: ParentAddon, LibStub\n");

        let parsed = scanner::parse_toc_content("SuperAddon", &raw);
        assert_eq!(parsed.title, "Super Addon");
        assert_eq!(parsed.version, "3.4.5");
        assert_eq!(parsed.interface_versions, vec!["110105", "110107", "16001"]);
        assert_eq!(parsed.wowi_id.as_deref(), Some("24766"));
        assert_eq!(parsed.tukui_id.as_deref(), Some("42"));
        assert_eq!(parsed.wago_id.as_deref(), Some("baNDD4No"));
        assert_eq!(parsed.x_part_of.as_deref(), Some("ParentAddon"));
        assert_eq!(parsed.dependencies, vec!["ParentAddon", "LibStub"]);
        assert!(parsed.author.starts_with("Ren"));
    }

    #[test]
    fn test_flavor_toc_priority_and_x_part_of_grouping() {
        let tmp = std::env::temp_dir().join(format!("wow_vault_toc_prio_{}", std::process::id()));
        let addons_dir = tmp.join("Interface").join("AddOns");
        let parent_dir = addons_dir.join("MySuite");
        let child_dir = addons_dir.join("MySuiteModule");
        let unrelated_dir = addons_dir.join("StandaloneAddon");
        std::fs::create_dir_all(&parent_dir).unwrap();
        std::fs::create_dir_all(&child_dir).unwrap();
        std::fs::create_dir_all(&unrelated_dir).unwrap();

        std::fs::write(
            parent_dir.join("MySuite.toc"),
            "## Interface: 110105\n## Title: MySuite Base\n## Version: 1.0\n",
        )
        .unwrap();
        std::fs::write(
            parent_dir.join("MySuite_Mainline.toc"),
            "## Interface: 110107\n## Title: MySuite Retail\n## Version: 1.1\n",
        )
        .unwrap();
        std::fs::write(
            parent_dir.join("MySuite_Forever.toc"),
            "## Interface: 16001\n## Title: MySuite Forever\n## Version: 1.0-forever\n",
        )
        .unwrap();
        std::fs::write(
            child_dir.join("MySuiteModule.toc"),
            "## Interface: 110107\n## Title: MySuite Module\n## X-Part-Of: MySuite\n",
        )
        .unwrap();
        std::fs::write(
            unrelated_dir.join("StandaloneAddon.toc"),
            "## Interface: 110107\n## Title: Standalone Addon\n",
        )
        .unwrap();

        // Check Retail TOC priority
        let retail_scanned =
            scanner::scan_addons_folder(tmp.to_str().unwrap(), Some("retail")).unwrap();
        let suite_retail = retail_scanned.iter().find(|s| s.folder_name == "MySuite").unwrap();
        assert_eq!(suite_retail.title, "MySuite Retail");
        assert_eq!(suite_retail.interface_versions, vec!["110107"]);
        assert_eq!(
            suite_retail.folders,
            vec!["MySuite".to_string(), "MySuiteModule".to_string()]
        );

        // Check Forever TOC priority
        let forever_scanned =
            scanner::scan_addons_folder(tmp.to_str().unwrap(), Some("forever")).unwrap();
        let suite_forever = forever_scanned.iter().find(|s| s.folder_name == "MySuite").unwrap();
        assert_eq!(suite_forever.title, "MySuite Forever");
        assert_eq!(suite_forever.interface_versions, vec!["16001"]);

        // Unmatched local addon must stay source="local" (never guessed as "wago")
        let converted = scanner::convert_scanned_to_addons(retail_scanned);
        let standalone = converted.iter().find(|a| a.name == "Standalone Addon").unwrap();
        assert_eq!(standalone.source, "local");
        assert_eq!(standalone.id, "local:StandaloneAddon");
        assert!(standalone.wago_slug.is_none());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_legacy_migration_to_per_flavor_vault_and_wow_root() {
        let tmp = std::env::temp_dir().join(format!("wow_vault_migrate_{}", std::process::id()));
        let app_dir = tmp.join("app_data");
        let wow_root = tmp.join("World of Warcraft");
        let retail_dir = wow_root.join("_retail_");
        std::fs::create_dir_all(&app_dir).unwrap();
        std::fs::create_dir_all(&retail_dir).unwrap();

        // Write legacy settings.json with only `wow_path` and legacy `game_flavor: "all"`
        let legacy_settings = serde_json::json!({
            "wow_path": retail_dir.to_string_lossy(),
            "github_token": null,
            "details_view_mode": "full",
            "game_flavor": "all"
        });
        std::fs::write(
            app_dir.join("settings.json"),
            serde_json::to_string_pretty(&legacy_settings).unwrap(),
        )
        .unwrap();

        // Write legacy addons.json
        let legacy_addons = vec![Addon {
            id: "github:WeakAuras/WeakAuras2".to_string(),
            name: "WeakAuras".to_string(),
            author: "WeakAuras Team".to_string(),
            source: "github".to_string(),
            repo: Some("WeakAuras/WeakAuras2".to_string()),
            wago_slug: None,
            wowi_id: None,
            installed_version: Some("5.19.0".to_string()),
            latest_version: Some("5.19.0".to_string()),
            has_update: false,
            folders: vec!["WeakAuras".to_string()],
            download_url: None,
            summary: None,
            image_url: None,
            updated_at: None,
            ignored: None,
            release_channel: None,
            interface_versions: None,
            managed: true,
            fingerprint: None,
            hidden: false,
            last_check_error: None,
        }];
        std::fs::write(
            app_dir.join("addons.json"),
            serde_json::to_string_pretty(&legacy_addons).unwrap(),
        )
        .unwrap();

        // First load performs migration
        let loaded = config::load_settings_in(&app_dir);
        assert_eq!(loaded.game_flavor.as_deref(), Some("retail"));
        assert_eq!(
            loaded.wow_root_path.as_deref(),
            Some(wow_root.to_string_lossy().as_ref())
        );
        assert!(app_dir.join("addons_retail.json").exists());
        assert!(app_dir.join("addons.json.legacy_backup").exists());

        let migrated_addons = config::load_addons_for_flavor_in(&app_dir, "retail");
        assert_eq!(migrated_addons.len(), 1);
        assert_eq!(migrated_addons[0].id, "github:WeakAuras/WeakAuras2");

        // Second load is idempotent
        let loaded_again = config::load_settings_in(&app_dir);
        assert_eq!(loaded_again.wow_root_path, loaded.wow_root_path);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_multi_flavor_detection_and_override() {
        let tmp = std::env::temp_dir().join(format!("wow_vault_flavors_{}", std::process::id()));
        let wow_root = tmp.join("World of Warcraft");
        let custom_forever = tmp.join("CustomForeverClient");
        std::fs::create_dir_all(wow_root.join("_retail_")).unwrap();
        std::fs::create_dir_all(wow_root.join("_classic_era_")).unwrap();
        std::fs::create_dir_all(wow_root.join("_classic_")).unwrap();
        std::fs::create_dir_all(&custom_forever).unwrap();

        let mut settings = Settings::default();
        settings.wow_root_path = Some(wow_root.to_string_lossy().to_string());
        settings.flavor_paths.insert(
            "forever".to_string(),
            custom_forever.to_string_lossy().to_string(),
        );

        let detected = config::detect_flavors(&settings);
        assert_eq!(detected.len(), 4);

        let retail = detected.iter().find(|f| f.id == "retail").unwrap();
        assert!(retail.detected);
        assert!(!retail.is_override);

        let forever = detected.iter().find(|f| f.id == "forever").unwrap();
        assert!(forever.detected);
        assert!(forever.is_override);
        assert_eq!(
            forever.resolved_path.as_deref(),
            Some(custom_forever.to_string_lossy().as_ref())
        );

        let classic_era = detected.iter().find(|f| f.id == "classic_era").unwrap();
        assert!(classic_era.detected);

        let classic = detected.iter().find(|f| f.id == "classic").unwrap();
        assert!(classic.detected);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_per_flavor_vault_isolation() {
        let tmp = std::env::temp_dir().join(format!("wow_vault_iso_{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();

        let retail_addon = Addon {
            id: "github:owner/retail-only".to_string(),
            name: "RetailOnly".to_string(),
            author: "Dev".to_string(),
            source: "github".to_string(),
            repo: Some("owner/retail-only".to_string()),
            wago_slug: None,
            wowi_id: None,
            installed_version: Some("1.0".to_string()),
            latest_version: Some("1.0".to_string()),
            has_update: false,
            folders: vec!["RetailOnly".to_string()],
            download_url: None,
            summary: None,
            image_url: None,
            updated_at: None,
            ignored: None,
            release_channel: None,
            interface_versions: Some(vec!["110105".to_string()]),
            managed: true,
            fingerprint: None,
            hidden: false,
            last_check_error: None,
        };

        let forever_addon = Addon {
            id: "github:owner/forever-only".to_string(),
            name: "ForeverOnly".to_string(),
            author: "Dev".to_string(),
            source: "github".to_string(),
            repo: Some("owner/forever-only".to_string()),
            wago_slug: None,
            wowi_id: None,
            installed_version: Some("1.60".to_string()),
            latest_version: Some("1.60".to_string()),
            has_update: false,
            folders: vec!["ForeverOnly".to_string()],
            download_url: None,
            summary: None,
            image_url: None,
            updated_at: None,
            ignored: None,
            release_channel: None,
            interface_versions: Some(vec!["16001".to_string()]),
            managed: true,
            fingerprint: None,
            hidden: false,
            last_check_error: None,
        };

        config::save_addons_for_flavor_in(&tmp, "retail", &[retail_addon]).unwrap();
        config::save_addons_for_flavor_in(&tmp, "forever", &[forever_addon]).unwrap();

        let retail_loaded = config::load_addons_for_flavor_in(&tmp, "retail");
        let forever_loaded = config::load_addons_for_flavor_in(&tmp, "forever");
        let classic_loaded = config::load_addons_for_flavor_in(&tmp, "classic_era");

        assert_eq!(retail_loaded.len(), 1);
        assert_eq!(retail_loaded[0].name, "RetailOnly");
        assert_eq!(forever_loaded.len(), 1);
        assert_eq!(forever_loaded[0].name, "ForeverOnly");
        assert!(classic_loaded.is_empty());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_catalogue_flavors_wowi_and_strict_flavor_rejection() {
        let csv_data = "id,name,full_name,url,description,last_updated,flavors,curse_id,wago_id,wowi_id,has_release_json,last_seen\n\
144394027,HandyNotes_MoleMachine,AcidWeb/HandyNotes_MoleMachine,https://github.com/AcidWeb/HandyNotes_MoleMachine,Display mole machines,2026-04-22,\"mainline,forever\",,baNDD4No,24766,True,2026-09-18\n\
78367104,Decursive,2072/Decursive,https://github.com/2072/Decursive,Decursive addon,2026-09-07,mainline,2154,,,False,2026-09-18";

        let entries = sources::parse_catalogue_csv(csv_data);
        assert_eq!(entries.len(), 2);

        assert_eq!(entries[0].flavors, vec!["mainline", "forever"]);
        assert_eq!(entries[0].wowi_id.as_deref(), Some("24766"));
        assert!(entries[0].has_release_json);
        assert!(sources::catalogue_entry_supports_flavor(&entries[0], "forever"));
        assert!(sources::catalogue_entry_supports_flavor(&entries[0], "retail"));

        assert_eq!(entries[1].flavors, vec!["mainline"]);
        assert!(!entries[1].has_release_json);
        assert!(!sources::catalogue_entry_supports_flavor(&entries[1], "forever"));

        // Strict release.json check: Retail-only release MUST reject WoW Forever instead of falling back
        let retail_only_meta = serde_json::json!({
            "releases": [
                {
                    "filename": "MyAddon-v1.0.zip",
                    "nolib": false,
                    "metadata": [{ "flavor": "mainline", "interface": 110105 }]
                }
            ]
        });
        let zip_assets = vec![("myaddon-v1.0.zip".to_string(), "https://dl/retail.zip".to_string())];

        let err = sources::match_release_json_asset_strict(&retail_only_meta, &zip_assets, "forever");
        assert!(err.is_err());
        assert!(err.unwrap_err().contains("No compatible WoW Forever build"));
    }

    #[tokio::test]
    async fn test_wago_inertia_version_extraction_and_409_refresh_state() {
        // 1. Inertia v2 <script data-page="app" type="application/json"> format (live verified)
        let html_v2 = r#"<html><body><script data-page="app" type="application/json">{"component":"Home","version":"f282405488c6a11fe591d99bb096b870","props":{}}</script></body></html>"#;
        assert_eq!(
            sources::extract_wago_inertia_version(html_v2).as_deref(),
            Some("f282405488c6a11fe591d99bb096b870")
        );

        // 2. Legacy Inertia v1 attribute fallback
        let html_v1 = r#"<div id="app" data-page="{&quot;version&quot;:&quot;legacy1234&quot;,&quot;props&quot;:{}}"></div>"#;
        assert_eq!(
            sources::extract_wago_inertia_version(html_v1).as_deref(),
            Some("legacy1234")
        );

        // 3. Structured Wago JSON addon item parsing (live verified schema)
        let item_json = serde_json::json!({
            "slug": "raiderio-mythic-plus-raid-progress-and-recruitment",
            "display_name": "Raider.IO Mythic Plus",
            "summary": "Mythic+ scores and raid progress",
            "thumbnail_image": "https://cdn.wago.io/thumbnails/example.jpg",
            "updated": "Dec 21, 2026",
            "downloads": 7997480,
            "owner": "TheFakeJah"
        });
        let parsed = sources::parse_wago_addon_item(&item_json).unwrap();
        assert_eq!(parsed.name, "Raider.IO Mythic Plus");
        assert_eq!(parsed.source.as_deref(), Some("wago"));
        assert_eq!(parsed.download_count, Some(7997480));
        assert_eq!(parsed.downloads.as_deref(), Some("8.0M"));
        assert_eq!(
            parsed.image_url.as_deref(),
            Some("https://cdn.wago.io/thumbnails/example.jpg")
        );

        // 4. AppState version cache invalidation (409 Conflict flow)
        let state = AppState::new();
        assert!(state.get_wago_version().await.is_none());
        state.set_wago_version("stale_hash".to_string()).await;
        assert_eq!(state.get_wago_version().await.as_deref(), Some("stale_hash"));
        state.clear_wago_version().await;
        assert!(state.get_wago_version().await.is_none());
        state.set_wago_version("f282405488c6a11fe591d99bb096b870".to_string()).await;
        assert_eq!(
            state.get_wago_version().await.as_deref(),
            Some("f282405488c6a11fe591d99bb096b870")
        );
    }

    #[test]
    fn test_wowi_url_id_parser_deserialization_and_scanner_matching() {
        // URL & ID parsing
        assert_eq!(sources::parse_wowi_id("3826").unwrap(), "3826");
        assert_eq!(sources::parse_wowi_id("wowi:3826").unwrap(), "3826");
        assert_eq!(
            sources::parse_wowi_id("https://www.wowinterface.com/downloads/info3826-CTMod.html").unwrap(),
            "3826"
        );
        assert_eq!(
            sources::parse_wowi_id("https://www.wowinterface.com/downloads/fileinfo.php?id=24766").unwrap(),
            "24766"
        );
        assert_eq!(
            sources::parse_wowi_id("https://api.mmoui.com/v4/game/WOW/filedetails/3826.json").unwrap(),
            "3826"
        );
        assert!(sources::parse_wowi_id("").is_err());
        assert!(sources::parse_wowi_id("https://example.com/nope").is_err());

        // Live-verified filelist.json & filedetails.json deserialization
        let filelist_sample = r#"[{
            "id": 3826,
            "categoryId": 19,
            "version": "11.0.2.3",
            "lastUpdate": 1724089877000,
            "addonStatus": "Live",
            "title": "CTMod",
            "author": "DahkCeles",
            "fileInfoUri": "https://www.wowinterface.com/downloads/info3826-CTMod.html",
            "downloads": 598831,
            "downloadsMonthly": 105,
            "favorites": 695,
            "gameVersions": ["11.0.2", "4.4.0", "1.15.2"],
            "addons": [{"path": "CT_Core", "addOnVersion": "11.0.2.3", "apiVersion": "110002"}]
        }]"#;
        let items: Vec<models::WowiFileListItem> = serde_json::from_str(filelist_sample).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, 3826);
        assert!(sources::wowi_supports_flavor(&items[0].game_versions, "retail"));
        assert!(sources::wowi_supports_flavor(&items[0].game_versions, "classic_era"));
        assert!(!sources::wowi_supports_flavor(&items[0].game_versions, "forever"));

        let details_sample = r#"[{
            "id": 3826,
            "version": "11.0.2.3",
            "lastUpdate": 1724089877000,
            "downloadUri": "https://cdn.wowinterface.com/downloads/getfile.php?id=3826&minion",
            "title": "CTMod",
            "author": "DahkCeles",
            "description": "[B]CTMod[/B] description",
            "downloads": 598831,
            "images": [{"thumbUrl": "https://cdn-wow.mmoui.com/preview/tiny/pvw29.jpg", "imageUrl": "https://cdn-wow.mmoui.com/preview/pvw29.jpg"}]
        }]"#;
        let details: Vec<models::WowiFileDetails> = serde_json::from_str(details_sample).unwrap();
        assert_eq!(details[0].title, "CTMod");
        assert_eq!(
            sources::strip_bbcode(details[0].description.as_deref().unwrap()),
            "CTMod description"
        );

        // Scanner auto-matching via X-WoWI-ID
        let scanned = vec![ScannedAddon {
            folder_name: "CT_Core".to_string(),
            folders: vec!["CT_Core".to_string()],
            title: "CTMod".to_string(),
            version: "11.0.2.3".to_string(),
            author: "DahkCeles".to_string(),
            notes: None,
            wago_id: None,
            curse_id: None,
            wowi_id: Some("3826".to_string()),
            tukui_id: None,
            interface_versions: vec!["110002".to_string()],
            fingerprint: None,
        }];
        let converted = scanner::convert_scanned_to_addons(scanned);
        assert_eq!(converted.len(), 1);
        assert_eq!(converted[0].source, "wowi");
        assert_eq!(converted[0].id, "wowi:3826");
        assert_eq!(converted[0].wowi_id.as_deref(), Some("3826"));
    }

    #[test]
    fn test_unified_search_deduplication_and_ranking() {
        let items = vec![
            // Duplicate #1: Plater on GitHub (no icon, no download count)
            WagoSearchResult {
                name: "Plater Nameplates".to_string(),
                summary: "Open source addon on GitHub: Tercioo/Plater-Nameplates".to_string(),
                slug: "github:Tercioo/Plater-Nameplates".to_string(),
                author: "Tercioo".to_string(),
                image_url: None,
                downloads: Some("GitHub".to_string()),
                updated_at: None,
                source: Some("github".to_string()),
                download_count: None,
                flavor_compatible: Some(true),
            },
            // Duplicate #2: Plater on Wago (richer: icon + 5M downloads)
            WagoSearchResult {
                name: "Plater Nameplates".to_string(),
                summary: "Highly customizable nameplate addon".to_string(),
                slug: "plater-nameplates".to_string(),
                author: "Terciob".to_string(),
                image_url: Some("https://cdn.wago.io/plater.png".to_string()),
                downloads: Some("5.0M".to_string()),
                updated_at: Some("2026-12-20".to_string()),
                source: Some("wago".to_string()),
                download_count: Some(5_000_000),
                flavor_compatible: Some(true),
            },
            // WoWInterface entry
            WagoSearchResult {
                name: "CTMod".to_string(),
                summary: "Classic UI suite".to_string(),
                slug: "wowi:3826".to_string(),
                author: "DahkCeles".to_string(),
                image_url: None,
                downloads: Some("598.8K".to_string()),
                updated_at: Some("2026-12-10".to_string()),
                source: Some("wowi".to_string()),
                download_count: Some(598_831),
                flavor_compatible: Some(true),
            },
            // Tukui entry
            WagoSearchResult {
                name: "ElvUI".to_string(),
                summary: "Complete UI replacement".to_string(),
                slug: "tukui:elvui".to_string(),
                author: "Elv".to_string(),
                image_url: Some("https://storage.tukui.org/ElvUI-Logo.png".to_string()),
                downloads: Some("Tukui Official".to_string()),
                updated_at: Some("2026-12-21".to_string()),
                source: Some("tukui".to_string()),
                download_count: Some(500_000),
                flavor_compatible: Some(true),
            },
        ];

        // Deduplicated from 4 -> 3; Plater keeps the richer Wago entry
        let ranked = sources::deduplicate_and_rank_results(items.clone(), "plater", "relevance");
        assert_eq!(ranked.len(), 3);
        assert_eq!(ranked[0].name, "Plater Nameplates");
        assert_eq!(ranked[0].source.as_deref(), Some("wago"));
        assert!(ranked[0].image_url.is_some());

        // Popularity sort puts 5M > 598.8K > 500K
        let by_pop = sources::deduplicate_and_rank_results(items, "", "popularity");
        assert_eq!(by_pop[0].name, "Plater Nameplates");
        assert_eq!(by_pop[1].name, "CTMod");
        assert_eq!(by_pop[2].name, "ElvUI");
    }

    #[test]
    fn test_validate_external_url_scheme_blocking() {
        assert!(validate_external_url("https://github.com/WeakAuras/WeakAuras2").is_ok());
        assert!(validate_external_url("http://www.wowinterface.com/downloads/info3826.html").is_ok());

        // Block dangerous / non-http(s) schemes
        assert!(validate_external_url("javascript:alert(1)").is_err());
        assert!(validate_external_url("file:///C:/Windows/System32/calc.exe").is_err());
        assert!(validate_external_url("cmd:///c/calc").is_err());
        assert!(validate_external_url("data:text/html,<script>alert(1)</script>").is_err());
        assert!(validate_external_url("").is_err());
    }

    #[test]
    fn test_wago_multi_flavor_retail_selection_and_toc_interface_prioritization() {
        // Real-world Wago /versions payload (VuhDo / BuffReminders / Targeted Spells):
        // Multi-flavor zip supports BOTH Retail (12.1.7) and WoW Forever (1.60.1).
        let releases = vec![
            serde_json::json!({
                "label": "v3.227-vanilla-classic",
                "stability": "stable",
                "download_link": "https://addons.wago.io/download/classic",
                "created_at": "2026-12-20T12:00:00Z",
                "supported_retail_patches": null,
                "supported_forever_patches": null,
                "supported_classic_patches": ["1.15.9"]
            }),
            serde_json::json!({
                "label": "v3.227-forever-only",
                "stability": "stable",
                "download_link": "https://addons.wago.io/download/forever-only",
                "created_at": "2026-12-20T11:00:00Z",
                "supported_retail_patches": null,
                "supported_forever_patches": ["1.60.1"],
                "supported_classic_patches": null
            }),
            serde_json::json!({
                "label": "v3.227",
                "stability": "stable",
                "download_link": "https://addons.wago.io/download/retail-and-forever",
                "created_at": "2026-12-20T10:00:00Z",
                "supported_retail_patches": ["12.1.7"],
                "supported_forever_patches": ["1.60.1"],
                "supported_classic_patches": null
            }),
        ];

        let retail_entries: Vec<_> = releases
            .iter()
            .filter_map(|r| sources::parse_wago_release_entry(r, "retail"))
            .collect();
        assert_eq!(retail_entries.len(), 3);
        // Classic-only and Forever-only must NOT match Retail
        assert!(!retail_entries[0].matches_active_flavor);
        assert!(!retail_entries[1].matches_active_flavor);
        // Multi-flavor Retail+Forever MUST match Retail
        assert!(retail_entries[2].matches_active_flavor);

        let best_retail = sources::select_best_wago_release(&retail_entries).unwrap();
        assert_eq!(best_retail.version.version, "v3.227");
        assert_eq!(
            best_retail.version.download_url,
            "https://addons.wago.io/download/retail-and-forever"
        );
        assert!(best_retail.version.game_version.starts_with("Retail (12.1.7)"));

        // Forever-only addon must NEVER match Retail
        let forever_only = vec![retail_entries[1].clone()];
        assert!(sources::select_best_wago_release(&forever_only).is_none());

        // Multi-interface `.toc` (TargetedSpells: `120007, 120100, 16001`) prioritizes active flavor
        let raw_ifaces = vec![
            "120007".to_string(),
            "120100".to_string(),
            "16001".to_string(),
        ];
        assert_eq!(
            scanner::filter_and_prioritize_interfaces(&raw_ifaces, Some("retail")),
            vec!["120007".to_string(), "120100".to_string()]
        );
        assert_eq!(
            scanner::filter_and_prioritize_interfaces(&raw_ifaces, Some("forever")),
            vec!["16001".to_string()]
        );
    }

    #[test]
    fn test_wowi_null_fields_deserialization_and_retail_filtering() {
        // Real-world api.mmoui.com/v4/game/WOW/filelist.json contains 3,277 items with `gameVersions: null`
        let payload = r#"[
            {
                "id": 3896,
                "categoryId": 24,
                "version": "v1.55.02",
                "lastUpdate": 1797174140000,
                "addonStatus": "Live",
                "title": "Atlas",
                "author": "arith",
                "downloads": 4728827,
                "downloadsMonthly": 502,
                "favorites": 5328,
                "gameVersions": ["2.5.6", "5.5.4", "1.15.9", "12.1.7"],
                "addons": [{"path": "Atlas", "addOnVersion": "v1.55.02", "apiVersion": "120107"}]
            },
            {
                "id": 3897,
                "categoryId": 24,
                "version": null,
                "lastUpdate": 1264031816000,
                "addonStatus": "Live",
                "title": "FlightMap",
                "author": "dhask",
                "downloads": 157686,
                "downloadsMonthly": null,
                "favorites": null,
                "gameVersions": null,
                "addons": null
            }
        ]"#;

        let items: Vec<models::WowiFileListItem> = serde_json::from_str(payload).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].title, "Atlas");
        assert!(sources::wowi_supports_flavor(&items[0].game_versions, "retail"));
        assert!(sources::wowi_supports_flavor(&items[0].game_versions, "classic"));
        assert!(sources::wowi_supports_flavor(&items[0].game_versions, "classic_era"));
        assert!(!sources::wowi_supports_flavor(&items[0].game_versions, "forever"));

        // Null fields deserialize cleanly to defaults instead of aborting the whole array
        assert_eq!(items[1].title, "FlightMap");
        assert!(items[1].game_versions.is_empty());
        assert!(items[1].addons.is_empty());
        assert_eq!(items[1].version, "");
    }

    #[test]
    fn test_bang_prefix_archon_grouping_fingerprint_and_managed_separation() {
        let tmp = std::env::temp_dir().join(format!("wow_vault_archon_{}", std::process::id()));
        let addons_dir = tmp.join("Interface").join("AddOns");
        for dir in ["!ArchonLogger", "ArchonTooltip", "ArchonTooltipDB_US", "TrackedAddon"] {
            std::fs::create_dir_all(addons_dir.join(dir)).unwrap();
        }

        std::fs::write(
            addons_dir.join("!ArchonLogger").join("!ArchonLogger.toc"),
            "## Interface: 120100\n## Title: Archon Logger\n## Version: 1.0.0\n",
        )
        .unwrap();
        std::fs::write(
            addons_dir.join("ArchonTooltip").join("ArchonTooltip.toc"),
            "## Interface: 120100\n## Title: Archon Tooltip\n## Version: 1.2.0\n",
        )
        .unwrap();
        std::fs::write(
            addons_dir
                .join("ArchonTooltipDB_US")
                .join("ArchonTooltipDB_US.toc"),
            "## Interface: 120100\n## Title: Archon Tooltip DB US\n## Version: 1.2.0\n",
        )
        .unwrap();
        std::fs::write(
            addons_dir.join("TrackedAddon").join("TrackedAddon.toc"),
            "## Interface: 120100\n## Title: Tracked Addon\n## Version: 2.0.0\n## X-Wago-ID: abc12345\n",
        )
        .unwrap();

        let scanned = scanner::scan_addons_folder(tmp.to_str().unwrap(), Some("retail")).unwrap();
        // `!ArchonLogger`, `ArchonTooltip`, `ArchonTooltipDB_US` must collapse into ONE `Archon` entry
        assert_eq!(scanned.len(), 2);
        let archon = scanned.iter().find(|s| s.title == "Archon").unwrap();
        assert_eq!(archon.folders.len(), 3);
        assert!(archon.folders.contains(&"!ArchonLogger".to_string()));
        assert!(archon.folders.contains(&"ArchonTooltip".to_string()));
        assert!(archon.folders.contains(&"ArchonTooltipDB_US".to_string()));
        assert!(archon
            .fingerprint
            .as_deref()
            .map(|fp| fp.starts_with("v1:"))
            .unwrap_or(false));

        // Fingerprint changes when `.toc` version changes
        let fp1 = archon.fingerprint.clone().unwrap();
        std::fs::write(
            addons_dir.join("ArchonTooltip").join("ArchonTooltip.toc"),
            "## Interface: 120100\n## Title: Archon Tooltip\n## Version: 1.3.0\n",
        )
        .unwrap();
        let fp2 =
            scanner::compute_addon_fingerprint(&addons_dir, &archon.folders, Some("retail"))
                .unwrap();
        assert_ne!(fp1, fp2);

        // External/unmatched Archon must be `managed: false`; X-Wago-ID matched addon must be `managed: true`
        let converted = scanner::convert_scanned_to_addons(scanned);
        let archon_addon = converted.iter().find(|a| a.name == "Archon").unwrap();
        assert_eq!(archon_addon.source, "local");
        assert!(!archon_addon.managed);

        let tracked_addon = converted.iter().find(|a| a.name == "Tracked Addon").unwrap();
        assert_eq!(tracked_addon.source, "wago");
        assert!(tracked_addon.managed);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_canonical_source_urls_and_github_full_version_history() {
        assert_eq!(
            sources::canonical_source_url("wago", "vuhdo").as_deref(),
            Some("https://addons.wago.io/addons/vuhdo")
        );
        assert_eq!(
            sources::canonical_source_url("github", "WeakAuras/WeakAuras2").as_deref(),
            Some("https://github.com/WeakAuras/WeakAuras2")
        );
        assert_eq!(
            sources::canonical_source_url("wowi", "3896").as_deref(),
            Some("https://www.wowinterface.com/downloads/info3896.html")
        );
        assert_eq!(
            sources::canonical_source_url("tukui", "elvui").as_deref(),
            Some("https://www.tukui.org/download.php?ui=elvui")
        );

        // Full GitHub version history (skips drafts, preserves multiple releases + stability + dates)
        let gh_releases = vec![
            serde_json::json!({
                "tag_name": "v3.0.0-draft",
                "draft": true,
                "prerelease": false,
                "published_at": "2026-12-21T00:00:00Z",
                "zipball_url": "https://api.github.com/zip/draft",
                "assets": []
            }),
            serde_json::json!({
                "tag_name": "v2.2.0-beta.1",
                "draft": false,
                "prerelease": true,
                "published_at": "2026-12-20T15:30:00Z",
                "body": "Beta fixes",
                "zipball_url": "https://api.github.com/zip/beta",
                "assets": [
                    { "name": "Addon-v2.2.0-retail.zip", "browser_download_url": "https://dl/v2.2.0-retail.zip" },
                    { "name": "Addon-v2.2.0-forever.zip", "browser_download_url": "https://dl/v2.2.0-forever.zip" }
                ]
            }),
            serde_json::json!({
                "tag_name": "v2.1.0",
                "draft": false,
                "prerelease": false,
                "published_at": "2026-12-10T10:00:00Z",
                "body": "Stable release",
                "zipball_url": "https://api.github.com/zip/210",
                "assets": [
                    { "name": "Addon-v2.1.0.zip", "browser_download_url": "https://dl/v2.1.0.zip" }
                ]
            }),
        ];

        let versions = sources::build_github_versions_from_releases(&gh_releases, "retail");
        assert_eq!(versions.len(), 2);
        assert_eq!(versions[0].version, "v2.2.0-beta.1");
        assert_eq!(versions[0].stability.as_deref(), Some("Beta"));
        assert_eq!(versions[0].download_url, "https://dl/v2.2.0-retail.zip");
        assert_eq!(versions[0].release_date.as_deref(), Some("2026-12-20"));
        assert_eq!(versions[1].version, "v2.1.0");
        assert_eq!(versions[1].stability.as_deref(), Some("Release"));
        assert_eq!(versions[1].download_url, "https://dl/v2.1.0.zip");
    }

    #[test]
    fn test_html_entity_decoding_wowi_retail_filtering_and_github_avatar() {
        // 1. Numeric decimal, hex, and named HTML entity decoding
        assert_eq!(
            sources::decode_html_entities("DBM &#54392;&#52852; &amp; &quot;Quotes&quot; &#x27;Test&#x27;"),
            "DBM \u{D478}\u{CE74} & \"Quotes\" 'Test'"
        );
        assert_eq!(
            sources::decode_html_entities("Plain Text Without Entities"),
            "Plain Text Without Entities"
        );

        // 2. Strict WoWInterface Retail filtering: accepts 10.x/11.x/12.x, rejects Classic-only, ancient 6.x-9.x, and null/empty
        assert!(sources::wowi_supports_flavor(&["12.1.7".to_string()], "retail"));
        assert!(sources::wowi_supports_flavor(&["11.0.2".to_string(), "1.15.2".to_string()], "retail"));
        assert!(sources::wowi_supports_flavor(&["10.2.7".to_string()], "retail"));
        assert!(!sources::wowi_supports_flavor(&["1.13.2".to_string()], "retail"));
        assert!(!sources::wowi_supports_flavor(&["1.15.9".to_string()], "retail"));
        assert!(!sources::wowi_supports_flavor(&["2.5.6".to_string()], "retail"));
        assert!(!sources::wowi_supports_flavor(&["3.4.3".to_string()], "retail"));
        assert!(!sources::wowi_supports_flavor(&["6.2".to_string()], "retail"));
        assert!(!sources::wowi_supports_flavor(&["9.2.7".to_string()], "retail"));
        assert!(!sources::wowi_supports_flavor(&[], "retail"));

        // 3. GitHub owner avatar fallback URL (zero API quota)
        assert_eq!(
            sources::github_avatar_url("GatherMate2/GatherMate2").as_deref(),
            Some("https://github.com/GatherMate2.png?size=96")
        );
        assert_eq!(
            sources::github_avatar_url("github:WeakAuras/WeakAuras2").as_deref(),
            Some("https://github.com/WeakAuras.png?size=96")
        );
        assert!(sources::github_avatar_url("").is_none());
        assert!(sources::github_avatar_url("../bad/repo").is_none());
    }

    #[test]
    fn test_gathermate2_storage_submodule_grouping() {
        let raw = vec![
            scanner::RawTocInfo {
                folder_name: "GatherMate2".to_string(),
                title: "GatherMate2".to_string(),
                version: "1.52.8".to_string(),
                author: "nevcairiel".to_string(),
                notes: None,
                wago_id: None,
                curse_id: None,
                wowi_id: Some("21293".to_string()),
                tukui_id: None,
                interface_versions: vec!["120107".to_string()],
                x_part_of: None,
                dependencies: vec![],
            },
            scanner::RawTocInfo {
                folder_name: "GatherMate2Storage_Dragonflight".to_string(),
                title: "GatherMate2: Storage for Dragonflight".to_string(),
                version: "1.52.3".to_string(),
                author: "nevcairiel".to_string(),
                notes: None,
                wago_id: None,
                curse_id: None,
                wowi_id: None,
                tukui_id: None,
                interface_versions: vec!["120107".to_string()],
                x_part_of: None,
                dependencies: vec![],
            },
            scanner::RawTocInfo {
                folder_name: "GatherMate2Storage_TheWarWithin".to_string(),
                title: "GatherMate2: Storage for The War Within".to_string(),
                version: "1.52.3".to_string(),
                author: "nevcairiel".to_string(),
                notes: None,
                wago_id: None,
                curse_id: None,
                wowi_id: None,
                tukui_id: None,
                interface_versions: vec!["120107".to_string()],
                x_part_of: None,
                dependencies: vec![],
            },
            scanner::RawTocInfo {
                folder_name: "GatherMate2Storage_Midnight".to_string(),
                title: "GatherMate2: Storage for Midnight".to_string(),
                version: "1.52.3".to_string(),
                author: "nevcairiel".to_string(),
                notes: None,
                wago_id: None,
                curse_id: None,
                wowi_id: None,
                tukui_id: None,
                interface_versions: vec!["120107".to_string()],
                x_part_of: None,
                dependencies: vec![],
            },
        ];

        let grouped = scanner::group_submodules(raw);
        assert_eq!(grouped.len(), 1);
        assert_eq!(grouped[0].folder_name, "GatherMate2");
        assert_eq!(grouped[0].folders.len(), 4);
        assert!(grouped[0].folders.contains(&"GatherMate2Storage_Dragonflight".to_string()));
        assert!(grouped[0].folders.contains(&"GatherMate2Storage_TheWarWithin".to_string()));
        assert!(grouped[0].folders.contains(&"GatherMate2Storage_Midnight".to_string()));
    }
}
