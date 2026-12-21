use chrono::Utc;
use reqwest::header::{ACCEPT, AUTHORIZATION, ETAG, HeaderMap, HeaderValue, IF_NONE_MATCH};
use reqwest::StatusCode;
use serde_json::Value;
use url::Url;

use crate::models::{
    Addon, AddonDetails, AddonVersion, CatalogueEntry, GitHubEtagEntry, TukuiAddon,
    WagoSearchResult,
};
use crate::state::AppState;
use std::fs;
use std::time::{Duration, SystemTime};

#[derive(Debug, Clone)]
pub struct GitHubReleaseResult {
    pub repo: String,
    pub name: String,
    pub author: String,
    pub summary: String,
    pub version: String,
    pub download_url: String,
    pub release_date: Option<String>,
    pub changelog: Option<String>,
    pub stability: String,
}

#[derive(Debug, Clone)]
pub struct GitHubUpdateResult {
    pub version: String,
    pub download_url: String,
    pub release_date: Option<String>,
}

/// Parses a GitHub repository specifier (`owner/repo`, `https://github.com/owner/repo/releases`, etc.)
/// into a canonical `"owner/repo"` string using the `url` crate.
pub fn parse_github_repo(input: &str) -> Result<String, String> {
    let trimmed = input.trim().trim_start_matches("github:").trim();
    if trimmed.is_empty() {
        return Err("GitHub repository cannot be empty. Use 'owner/repo' or a GitHub URL.".to_string());
    }

    // If it looks like a URL or starts with github.com / www.github.com
    let candidate_url = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        Some(trimmed.to_string())
    } else if trimmed.to_lowercase().starts_with("github.com/")
        || trimmed.to_lowercase().starts_with("www.github.com/")
    {
        Some(format!("https://{}", trimmed))
    } else {
        None
    };

    let (owner, repo_raw) = if let Some(url_str) = candidate_url {
        let parsed = Url::parse(&url_str)
            .map_err(|_| "Invalid GitHub URL. Use 'owner/repo' or 'https://github.com/owner/repo'.".to_string())?;
        let host = parsed.host_str().unwrap_or("").to_lowercase();
        if host != "github.com" && host != "www.github.com" {
            return Err(format!("Unsupported host '{}'. Only github.com URLs are supported.", host));
        }

        let segments: Vec<&str> = parsed
            .path_segments()
            .map(|s| s.filter(|seg| !seg.is_empty()).collect())
            .unwrap_or_default();

        if segments.len() < 2 {
            return Err("Invalid GitHub URL: expected 'https://github.com/owner/repo'.".to_string());
        }
        (segments[0].to_string(), segments[1].to_string())
    } else {
        // Plain "owner/repo" shorthand
        let clean = trimmed.trim_matches('/');
        let parts: Vec<&str> = clean.split('/').filter(|s| !s.is_empty()).collect();
        if parts.len() != 2 {
            return Err("Invalid GitHub repo format. Use 'owner/repo' or a full GitHub URL.".to_string());
        }
        (parts[0].to_string(), parts[1].to_string())
    };

    let repo = repo_raw.strip_suffix(".git").unwrap_or(&repo_raw).to_string();

    let is_valid_segment = |s: &str| -> bool {
        !s.is_empty()
            && s != "."
            && s != ".."
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
    };

    if !is_valid_segment(&owner) || !is_valid_segment(&repo) {
        return Err("Invalid GitHub owner or repository name.".to_string());
    }

    Ok(format!("{}/{}", owner, repo))
}

fn build_github_headers(token: Option<&str>, etag: Option<&str>) -> (HeaderMap, bool) {
    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT, HeaderValue::from_static("application/vnd.github+json"));

    let mut authenticated = false;
    if let Some(t) = token {
        let trimmed = t.trim();
        if !trimmed.is_empty() {
            if let Ok(val) = HeaderValue::from_str(&format!("Bearer {}", trimmed)) {
                headers.insert(AUTHORIZATION, val);
                authenticated = true;
            }
        }
    }

    if let Some(tag) = etag {
        if let Ok(val) = HeaderValue::from_str(tag) {
            headers.insert(IF_NONE_MATCH, val);
        }
    }

    (headers, authenticated)
}

/// Performs a conditional GitHub API GET request with ETag caching (`If-None-Match`)
/// and tracks `X-RateLimit-*` headers in `AppState`.
pub async fn github_get_json(
    state: &AppState,
    url: &str,
    token: Option<&str>,
) -> Result<(StatusCode, Option<Value>), String> {
    let cached = state.get_etag_entry(url).await;
    let etag_ref = cached.as_ref().map(|c| c.etag.as_str());
    let (headers, authenticated) = build_github_headers(token, etag_ref);

    let res = state
        .http
        .get(url)
        .headers(headers)
        .send()
        .await
        .map_err(|e| format!("GitHub request failed: {}", e))?;

    let status = res.status();
    state.update_rate_limit(res.headers(), authenticated).await;

    if status == StatusCode::NOT_MODIFIED {
        if let Some(entry) = cached {
            return Ok((StatusCode::NOT_MODIFIED, Some(entry.body)));
        }
        return Err("GitHub returned 304 Not Modified without a cached payload".to_string());
    }

    if status == StatusCode::NOT_FOUND {
        return Ok((StatusCode::NOT_FOUND, None));
    }

    if status == StatusCode::FORBIDDEN || status == StatusCode::TOO_MANY_REQUESTS {
        let rl = state.get_rate_limit().await;
        if rl.remaining == Some(0) {
            return Err(if authenticated {
                "GitHub API rate limit exceeded for your Personal Access Token. Please wait until reset.".to_string()
            } else {
                "GitHub API rate limit exceeded (60 req/hr unauthenticated). Add a free GitHub PAT in Settings for 5,000 req/hr.".to_string()
            });
        }
        return Err(format!("GitHub API access denied: HTTP {}", status));
    }

    if !status.is_success() {
        return Err(format!("GitHub API error: HTTP {}", status));
    }

    let response_etag = res
        .headers()
        .get(ETAG)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());

    let json: Value = res
        .json()
        .await
        .map_err(|e| format!("Failed to parse GitHub JSON response: {}", e))?;

    if let Some(etag) = response_etag {
        state
            .set_etag_entry(
                url.to_string(),
                GitHubEtagEntry {
                    etag,
                    body: json.clone(),
                    updated_at: Utc::now().timestamp(),
                },
            )
            .await;
    }

    Ok((status, Some(json)))
}

/// Selects the best GitHub release from a `/releases` array based on the requested channel.
pub fn select_release_for_channel<'a>(
    releases: &'a [Value],
    release_channel: Option<&str>,
) -> Option<&'a Value> {
    let non_draft: Vec<&Value> = releases
        .iter()
        .filter(|r| !r["draft"].as_bool().unwrap_or(false))
        .collect();

    if non_draft.is_empty() {
        return None;
    }

    match release_channel.unwrap_or("release").to_lowercase().as_str() {
        "alpha" => non_draft.into_iter().next(),
        "beta" => non_draft
            .iter()
            .copied()
            .find(|r| {
                let tag = r["tag_name"].as_str().unwrap_or("").to_lowercase();
                let name = r["name"].as_str().unwrap_or("").to_lowercase();
                !tag.contains("alpha") && !name.contains("alpha")
            })
            .or_else(|| non_draft.into_iter().next()),
        _ => non_draft
            .iter()
            .copied()
            .find(|r| !r["prerelease"].as_bool().unwrap_or(false))
            .or_else(|| non_draft.into_iter().next()),
    }
}

/// Resolves the best `.zip` download URL from BigWigs Packager `release.json` metadata.
/// Returns `Ok(Some(url))` if matched, `Ok(None)` if `release.json` had no flavor metadata,
/// or `Err(msg)` if `release.json` explicitly lists releases for other flavors and none for `game_flavor`.
pub fn match_release_json_asset_strict(
    release_meta: &Value,
    zip_assets: &[(String, String)],
    game_flavor: &str,
) -> Result<Option<String>, String> {
    let releases = match release_meta["releases"].as_array() {
        Some(r) if !r.is_empty() => r,
        _ => return Ok(None),
    };

    let norm_flavor = crate::config::normalize_flavor_id(Some(game_flavor));
    let target_flavors: &[&str] = match norm_flavor {
        "forever" => &["forever"],
        "classic_era" => &["classic", "vanilla"],
        "classic" => &["mists", "cata", "wrath", "bcc", "tbc", "classic"],
        _ => &["mainline", "retail"],
    };

    let mut available_flavors: Vec<String> = Vec::new();
    for rel in releases {
        if let Some(metas) = rel["metadata"].as_array() {
            for m in metas {
                if let Some(fl) = m["flavor"].as_str() {
                    let fl_low = fl.to_lowercase();
                    if !available_flavors.contains(&fl_low) {
                        available_flavors.push(fl_low);
                    }
                }
            }
        }
    }

    // Prefer non-nolib builds first, then allow nolib if that's all that matches
    for allow_nolib in [false, true] {
        for rel in releases {
            let is_nolib = rel["nolib"].as_bool().unwrap_or(false);
            if is_nolib && !allow_nolib {
                continue;
            }
            let filename = match rel["filename"].as_str() {
                Some(f) => f.to_lowercase(),
                None => continue,
            };
            let matches_flavor = rel["metadata"]
                .as_array()
                .map(|metas| {
                    metas.iter().any(|m| {
                        m["flavor"]
                            .as_str()
                            .map(|fl| target_flavors.contains(&fl.to_lowercase().as_str()))
                            .unwrap_or(false)
                    })
                })
                .unwrap_or(false);

            if matches_flavor {
                if let Some((_, url)) = zip_assets.iter().find(|(name, _)| *name == filename) {
                    return Ok(Some(url.clone()));
                }
            }
        }
    }

    if !available_flavors.is_empty() {
        return Err(format!(
            "No compatible {} build found in this release (available flavors: {}).",
            crate::config::flavor_label(Some(norm_flavor)),
            available_flavors.join(", ")
        ));
    }

    Ok(None)
}

pub fn match_release_json_asset(
    release_meta: &Value,
    zip_assets: &[(String, String)],
    game_flavor: &str,
) -> Option<String> {
    match_release_json_asset_strict(release_meta, zip_assets, game_flavor)
        .ok()
        .flatten()
}

fn asset_has_explicit_other_flavor_tag(name: &str, norm_flavor: &str) -> bool {
    let is_retail_tagged = name.contains("retail") || name.contains("mainline");
    let is_forever_tagged = name.contains("forever");
    let is_classic_era_tagged = name.contains("vanilla") || name.contains("era");
    let is_classic_prog_tagged = name.contains("cata")
        || name.contains("mists")
        || name.contains("mop")
        || name.contains("wotlk")
        || name.contains("wrath")
        || name.contains("bcc")
        || name.contains("tbc");
    let is_classic_generic = name.contains("classic");

    match norm_flavor {
        "forever" => is_retail_tagged || is_classic_era_tagged || is_classic_prog_tagged || is_classic_generic,
        "classic_era" => is_retail_tagged || is_forever_tagged || is_classic_prog_tagged,
        "classic" => is_retail_tagged || is_forever_tagged || is_classic_era_tagged,
        _ => is_forever_tagged || is_classic_era_tagged || is_classic_prog_tagged || is_classic_generic,
    }
}

async fn resolve_github_release_download_url(
    state: &AppState,
    rel_json: &Value,
    game_flavor: Option<&str>,
    token: Option<&str>,
) -> Result<String, String> {
    let norm_flavor = crate::config::normalize_flavor_id(game_flavor);
    let mut download_url = None;

    if let Some(assets) = rel_json["assets"].as_array() {
        let zip_assets: Vec<(String, String)> = assets
            .iter()
            .filter_map(|asset| {
                let name = asset["name"].as_str()?.to_lowercase();
                let url = asset["browser_download_url"].as_str()?.to_string();
                if name.ends_with(".zip") {
                    Some((name, url))
                } else {
                    None
                }
            })
            .collect();

        // 1. Prefer BigWigs Packager `release.json` when attached (strict flavor enforcement)
        if !zip_assets.is_empty() {
            if let Some(rj_url) = assets.iter().find_map(|asset| {
                let name = asset["name"].as_str()?;
                if name.eq_ignore_ascii_case("release.json") {
                    asset["browser_download_url"].as_str()
                } else {
                    None
                }
            }) {
                let (headers, _) = build_github_headers(token, None);
                if let Ok(resp) = state.http.get(rj_url).headers(headers).send().await {
                    if resp.status().is_success() {
                        if let Ok(meta_json) = resp.json::<Value>().await {
                            if let Some(url) =
                                match_release_json_asset_strict(&meta_json, &zip_assets, norm_flavor)?
                            {
                                download_url = Some(url);
                            }
                        }
                    }
                }
            }
        }

        // 2. Fallback to filename heuristics with strict cross-flavor protection
        if download_url.is_none() && !zip_assets.is_empty() {
            if norm_flavor == "forever" {
                if let Some((_, url)) = zip_assets
                    .iter()
                    .find(|(name, _)| name.contains("forever"))
                {
                    download_url = Some(url.clone());
                }
            } else if norm_flavor == "classic_era" {
                if let Some((_, url)) = zip_assets.iter().find(|(name, _)| {
                    name.contains("vanilla") || name.contains("era") || name.contains("classic")
                }) {
                    download_url = Some(url.clone());
                }
            } else if norm_flavor == "classic" {
                if let Some((_, url)) = zip_assets.iter().find(|(name, _)| {
                    name.contains("mists")
                        || name.contains("mop")
                        || name.contains("cata")
                        || name.contains("classic")
                }) {
                    download_url = Some(url.clone());
                }
            } else {
                if let Some((_, url)) = zip_assets
                    .iter()
                    .find(|(name, _)| name.contains("retail") || name.contains("mainline"))
                {
                    download_url = Some(url.clone());
                }
            }

            // Allow an untagged/universal zip (no flavor keywords at all),
            // but NEVER silently install an asset explicitly tagged for another flavor.
            if download_url.is_none() {
                if let Some((_, url)) = zip_assets
                    .iter()
                    .find(|(name, _)| !asset_has_explicit_other_flavor_tag(name, norm_flavor))
                {
                    download_url = Some(url.clone());
                } else {
                    return Err(format!(
                        "No compatible {} .zip asset found in this GitHub release (only other game flavors are attached).",
                        crate::config::flavor_label(Some(norm_flavor))
                    ));
                }
            }
        }
    }

    download_url
        .or_else(|| rel_json["zipball_url"].as_str().map(|s| s.to_string()))
        .ok_or_else(|| "Could not find a downloadable zip asset in this release".to_string())
}

async fn fetch_github_default_branch_fallback(
    state: &AppState,
    clean_repo: &str,
    known_default_branch: Option<&str>,
    token: Option<&str>,
) -> Result<(String, String, Option<String>), String> {
    let default_branch = if let Some(branch) = known_default_branch {
        branch.to_string()
    } else {
        let repo_url = format!("https://api.github.com/repos/{}", clean_repo);
        let (_, repo_opt) = github_get_json(state, &repo_url, token).await?;
        let repo_json = repo_opt
            .ok_or_else(|| format!("GitHub repository '{}' not found.", clean_repo))?;
        repo_json["default_branch"]
            .as_str()
            .unwrap_or("main")
            .to_string()
    };

    let commit_url = format!(
        "https://api.github.com/repos/{}/commits/{}",
        clean_repo, default_branch
    );
    let (_, commit_opt) = github_get_json(state, &commit_url, token).await?;
    let commit_json = commit_opt.ok_or_else(|| {
        format!(
            "No published releases or commits found for '{}' (branch '{}').",
            clean_repo, default_branch
        )
    })?;

    let sha = commit_json["sha"]
        .as_str()
        .ok_or_else(|| format!("Could not resolve latest commit SHA for '{}'.", clean_repo))?;

    let short_sha = &sha[..sha.len().min(7)];
    let version = format!("{}-{}", default_branch, short_sha);
    let zipball_url = format!(
        "https://api.github.com/repos/{}/zipball/{}",
        clean_repo, sha
    );
    let commit_date = commit_json["commit"]["committer"]["date"]
        .as_str()
        .map(|s| s.split('T').next().unwrap_or(s).to_string());

    Ok((version, zipball_url, commit_date))
}

async fn fetch_release_json_for_channel(
    state: &AppState,
    clean_repo: &str,
    token: Option<&str>,
    release_channel: Option<&str>,
) -> Result<Option<Value>, String> {
    let channel = release_channel.unwrap_or("release").to_lowercase();
    if channel == "beta" || channel == "alpha" {
        let list_url = format!("https://api.github.com/repos/{}/releases?per_page=15", clean_repo);
        let (status, body) = github_get_json(state, &list_url, token).await?;
        if status == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if let Some(arr) = body.as_ref().and_then(|v| v.as_array()) {
            return Ok(select_release_for_channel(arr, Some(&channel)).cloned());
        }
        return Ok(None);
    }

    let latest_url = format!("https://api.github.com/repos/{}/releases/latest", clean_repo);
    let (status, body) = github_get_json(state, &latest_url, token).await?;
    if status == StatusCode::NOT_FOUND {
        return Ok(None);
    }
    Ok(body)
}

/// Fetches full GitHub repo metadata + latest release (or default-branch commit fallback).
/// Used when adding, linking, or viewing details for a GitHub addon.
pub async fn fetch_github_release(
    state: &AppState,
    repo: &str,
    token: Option<&str>,
    game_flavor: Option<&str>,
    release_channel: Option<&str>,
) -> Result<GitHubReleaseResult, String> {
    let clean_repo = parse_github_repo(repo)?;

    let repo_url = format!("https://api.github.com/repos/{}", clean_repo);
    let (_, repo_opt) = github_get_json(state, &repo_url, token).await?;
    let repo_json = repo_opt
        .ok_or_else(|| format!("GitHub repository '{}' not found (HTTP 404).", clean_repo))?;

    let name = repo_json["name"]
        .as_str()
        .unwrap_or(&clean_repo)
        .to_string();
    let author = repo_json["owner"]["login"]
        .as_str()
        .unwrap_or("Unknown")
        .to_string();
    let summary = repo_json["description"]
        .as_str()
        .unwrap_or("GitHub WoW Addon")
        .to_string();
    let default_branch = repo_json["default_branch"].as_str();

    if let Some(rel_json) =
        fetch_release_json_for_channel(state, &clean_repo, token, release_channel).await?
    {
        let version = rel_json["tag_name"]
            .as_str()
            .unwrap_or("latest")
            .to_string();
        let download_url =
            resolve_github_release_download_url(state, &rel_json, game_flavor, token).await?;
        let release_date = rel_json["published_at"]
            .as_str()
            .map(|s| s.split('T').next().unwrap_or(s).to_string());
        let changelog = rel_json["body"].as_str().map(|s| s.to_string());
        let stability = if rel_json["prerelease"].as_bool().unwrap_or(false) {
            "Beta".to_string()
        } else {
            "Release".to_string()
        };

        return Ok(GitHubReleaseResult {
            repo: clean_repo,
            name,
            author,
            summary,
            version,
            download_url,
            release_date,
            changelog,
            stability,
        });
    }

    // Fallback: no published releases -> track default branch latest commit SHA + zipball
    let (version, download_url, release_date) =
        fetch_github_default_branch_fallback(state, &clean_repo, default_branch, token).await?;

    Ok(GitHubReleaseResult {
        repo: clean_repo,
        name,
        author,
        summary,
        version,
        download_url,
        release_date,
        changelog: Some("Tracked from default branch (no published GitHub Releases).".to_string()),
        stability: "Branch".to_string(),
    })
}

/// Lightweight update check for an already-tracked GitHub addon.
/// Skips `/repos/{owner}/{repo}` completely when releases exist and leverages ETag `304 Not Modified`.
pub async fn fetch_github_update(
    state: &AppState,
    repo: &str,
    token: Option<&str>,
    game_flavor: Option<&str>,
    release_channel: Option<&str>,
) -> Result<GitHubUpdateResult, String> {
    let clean_repo = parse_github_repo(repo)?;

    if let Some(rel_json) =
        fetch_release_json_for_channel(state, &clean_repo, token, release_channel).await?
    {
        let version = rel_json["tag_name"]
            .as_str()
            .unwrap_or("latest")
            .to_string();
        let download_url =
            resolve_github_release_download_url(state, &rel_json, game_flavor, token).await?;
        let release_date = rel_json["published_at"]
            .as_str()
            .map(|s| s.split('T').next().unwrap_or(s).to_string());

        return Ok(GitHubUpdateResult {
            version,
            download_url,
            release_date,
        });
    }

    let (version, download_url, release_date) =
        fetch_github_default_branch_fallback(state, &clean_repo, None, token).await?;

    Ok(GitHubUpdateResult {
        version,
        download_url,
        release_date,
    })
}

pub async fn fetch_wago_addon(
    state: &AppState,
    slug_or_url: &str,
    game_flavor: Option<&str>,
) -> Result<Addon, String> {
    let slug = slug_or_url
        .trim()
        .trim_start_matches("https://addons.wago.io/addons/")
        .trim_end_matches('/');

    let details = fetch_wago_details(state, slug, game_flavor).await?;
    if details.download_url.is_none() {
        return Err(format!(
            "No compatible {} build is available on Wago for '{}'.",
            crate::config::flavor_label(game_flavor),
            details.name
        ));
    }

    Ok(Addon {
        id: format!("wago:{}", slug),
        name: details.name,
        author: details.author,
        source: "wago".to_string(),
        repo: None,
        wago_slug: Some(slug.to_string()),
        installed_version: None,
        latest_version: details.latest_version,
        has_update: true,
        folders: Vec::new(),
        download_url: details.download_url,
        summary: Some(details.summary),
        image_url: details.image_url,
        updated_at: None,
        ignored: None,
        release_channel: None,
        interface_versions: None,
    })
}

pub async fn browse_wago(
    state: &AppState,
    page: u32,
    query: Option<String>,
    category: Option<String>,
) -> Result<Vec<WagoSearchResult>, String> {
    let mut url = format!("https://addons.wago.io/?page={}", page);
    if let Some(q) = query {
        if !q.trim().is_empty() {
            url.push_str(&format!("&search={}", urlencoding(q.trim())));
        }
    }
    if let Some(cat) = category {
        if !cat.trim().is_empty() && cat != "all" {
            url.push_str(&format!("&category={}", urlencoding(cat.trim())));
        }
    }

    let res = state
        .http
        .get(&url)
        .header("X-Inertia", "true")
        .header("X-Inertia-Version", "c6db0d1fefc7506d695898e263277ce5")
        .send()
        .await
        .map_err(|e| format!("Wago catalog error: {}", e))?;

    if !res.status().is_success() {
        return Err(format!("Wago catalog returned HTTP {}", res.status()));
    }

    let json: Value = res
        .json()
        .await
        .map_err(|e| format!("Failed to parse Wago catalog JSON: {}", e))?;

    let mut results = Vec::new();
    if let Some(items) = json["props"]["addons"]["data"].as_array() {
        for item in items {
            if let Some(html) = item.as_str() {
                if let Some(parsed) = parse_wago_search_card(html) {
                    results.push(parsed);
                }
            }
        }
    }

    Ok(results)
}

// ----------------------------------------------------
// Open GitHub WoW Addon Catalogue (layday/github-wow-addon-catalogue)
// ----------------------------------------------------

pub fn parse_catalogue_csv(content: &str) -> Vec<CatalogueEntry> {
    let mut entries = Vec::new();
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut current_row: Vec<String> = Vec::new();
    let mut current_field = String::new();
    let mut in_quotes = false;
    let mut chars = content.chars().peekable();

    while let Some(c) = chars.next() {
        if c == '"' {
            if in_quotes && chars.peek() == Some(&'"') {
                current_field.push('"');
                chars.next();
            } else {
                in_quotes = !in_quotes;
            }
        } else if c == ',' && !in_quotes {
            current_row.push(current_field.trim().to_string());
            current_field.clear();
        } else if (c == '\n' || c == '\r') && !in_quotes {
            if c == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            current_row.push(current_field.trim().to_string());
            current_field.clear();
            if !current_row.is_empty() && (current_row.len() > 1 || !current_row[0].is_empty()) {
                rows.push(std::mem::take(&mut current_row));
            }
        } else {
            current_field.push(c);
        }
    }
    if !current_field.is_empty() || !current_row.is_empty() {
        current_row.push(current_field.trim().to_string());
        rows.push(current_row);
    }

    if rows.is_empty() {
        return entries;
    }

    // Header: id,name,full_name,url,description,last_updated,flavors,curse_id,wago_id,wowi_id,has_release_json,last_seen
    for row in rows.into_iter().skip(1) {
        if row.len() >= 4 {
            let name = row.get(1).cloned().unwrap_or_default();
            let full_name = row.get(2).cloned().unwrap_or_default();
            let url = row.get(3).cloned().unwrap_or_default();
            let description = row.get(4).filter(|s| !s.is_empty()).cloned();
            let flavors: Vec<String> = row
                .get(6)
                .map(|raw| {
                    raw.split(|c: char| c == ',' || c == ';' || c == '|' || c.is_whitespace())
                        .map(|s| s.trim().to_lowercase())
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            let curse_id = row.get(7).filter(|s| !s.is_empty() && s.as_str() != "0").cloned();
            let wago_id = row.get(8).filter(|s| !s.is_empty() && s.as_str() != "0").cloned();
            let wowi_id = row.get(9).filter(|s| !s.is_empty() && s.as_str() != "0").cloned();
            let has_release_json = row
                .get(10)
                .map(|s| s.eq_ignore_ascii_case("true") || s == "1")
                .unwrap_or(false);

            if !full_name.is_empty() && !name.is_empty() {
                entries.push(CatalogueEntry {
                    name,
                    full_name,
                    url,
                    description,
                    curse_id,
                    wago_id,
                    flavors,
                    wowi_id,
                    has_release_json,
                });
            }
        }
    }
    entries
}

pub fn catalogue_entry_supports_flavor(entry: &CatalogueEntry, game_flavor: &str) -> bool {
    if entry.flavors.is_empty() {
        return true;
    }
    let norm = crate::config::normalize_flavor_id(Some(game_flavor));
    let targets: &[&str] = match norm {
        "forever" => &["forever"],
        "classic_era" => &["classic", "vanilla", "classic_era"],
        "classic" => &["mists", "cata", "wrath", "bcc", "tbc", "classic"],
        _ => &["mainline", "retail"],
    };
    entry
        .flavors
        .iter()
        .any(|fl| targets.contains(&fl.as_str()))
}

pub async fn get_addon_catalogue_with_index(
    state: &AppState,
    github_token: Option<&str>,
) -> (Vec<CatalogueEntry>, CatalogueIndex) {
    // 1. Check in-memory TTL cache first
    if let Some(cached) = state.get_cached_catalogue().await {
        return cached;
    }

    let cache_file = crate::config::get_app_dir().join("addon_catalogue.csv");
    let cache_valid = if cache_file.exists() {
        if let Ok(metadata) = fs::metadata(&cache_file) {
            if let Ok(modified) = metadata.modified() {
                if let Ok(elapsed) = SystemTime::now().duration_since(modified) {
                    elapsed < Duration::from_secs(24 * 3600) && metadata.len() > 1000
                } else {
                    false
                }
            } else {
                false
            }
        } else {
            false
        }
    } else {
        false
    };

    if cache_valid {
        if let Ok(content) = fs::read_to_string(&cache_file) {
            let entries = parse_catalogue_csv(&content);
            if !entries.is_empty() {
                let index = CatalogueIndex::build(&entries);
                state.set_cached_catalogue(entries.clone(), index.clone()).await;
                return (entries, index);
            }
        }
    }

    // 2. Fetch raw CSV from GitHub using shared HTTP client
    let direct_url =
        "https://raw.githubusercontent.com/layday/github-wow-addon-catalogue/main/addons.csv";
    if let Ok(r) = state.http.get(direct_url).send().await {
        if r.status().is_success() {
            if let Ok(content) = r.text().await {
                if !content.trim().is_empty() {
                    let _ = fs::write(&cache_file, &content);
                    let entries = parse_catalogue_csv(&content);
                    if !entries.is_empty() {
                        let index = CatalogueIndex::build(&entries);
                        state.set_cached_catalogue(entries.clone(), index.clone()).await;
                        return (entries, index);
                    }
                }
            }
        }
    }

    // 3. Fallback: GitHub releases API with ETag + optional PAT
    let rel_url =
        "https://api.github.com/repos/layday/github-wow-addon-catalogue/releases/latest";
    if let Ok((_, Some(json))) = github_get_json(state, rel_url, github_token).await {
        if let Some(assets) = json["assets"].as_array() {
            for asset in assets {
                let asset_name = asset["name"].as_str().unwrap_or("");
                if asset_name.ends_with(".csv") {
                    if let Some(durl) = asset["browser_download_url"].as_str() {
                        if let Ok(asset_res) = state.http.get(durl).send().await {
                            if asset_res.status().is_success() {
                                if let Ok(content) = asset_res.text().await {
                                    let _ = fs::write(&cache_file, &content);
                                    let entries = parse_catalogue_csv(&content);
                                    let index = CatalogueIndex::build(&entries);
                                    state.set_cached_catalogue(entries.clone(), index.clone()).await;
                                    return (entries, index);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // 4. Final fallback to stale disk cache if present
    if cache_file.exists() {
        if let Ok(content) = fs::read_to_string(&cache_file) {
            let entries = parse_catalogue_csv(&content);
            let index = CatalogueIndex::build(&entries);
            state.set_cached_catalogue(entries.clone(), index.clone()).await;
            return (entries, index);
        }
    }

    (Vec::new(), CatalogueIndex::default())
}

pub async fn get_addon_catalogue(
    state: &AppState,
    github_token: Option<&str>,
) -> Vec<CatalogueEntry> {
    get_addon_catalogue_with_index(state, github_token).await.0
}

#[derive(Debug, Clone, Default)]
pub struct CatalogueIndex {
    pub by_curse_id: std::collections::HashMap<String, CatalogueEntry>,
    pub by_wago_id: std::collections::HashMap<String, CatalogueEntry>,
    pub by_name: std::collections::HashMap<String, CatalogueEntry>,
}

impl CatalogueIndex {
    pub fn build(entries: &[CatalogueEntry]) -> Self {
        let mut index = Self::default();
        for entry in entries {
            if let Some(cid) = &entry.curse_id {
                let clean_cid = cid.trim().to_string();
                if !clean_cid.is_empty() && clean_cid != "0" {
                    index.by_curse_id.insert(clean_cid, entry.clone());
                }
            }
            if let Some(wid) = &entry.wago_id {
                let clean_wid = wid.trim().to_string();
                if !clean_wid.is_empty() && clean_wid != "0" {
                    index.by_wago_id.insert(clean_wid, entry.clone());
                }
            }
            let clean_name = entry.name.trim().to_lowercase().replace(' ', "-").replace('_', "-");
            if !clean_name.is_empty() {
                index.by_name.insert(clean_name, entry.clone());
            }
            let raw_name = entry.name.trim().to_lowercase();
            if !raw_name.is_empty() {
                index.by_name.insert(raw_name, entry.clone());
            }
        }
        index
    }

    pub fn lookup(
        &self,
        curse_id: Option<&str>,
        wago_id: Option<&str>,
        folder_or_name: &str,
    ) -> Option<&CatalogueEntry> {
        if let Some(cid) = curse_id {
            let clean_cid = cid.trim();
            if !clean_cid.is_empty() && clean_cid != "0" {
                if let Some(found) = self.by_curse_id.get(clean_cid) {
                    return Some(found);
                }
            }
        }

        if let Some(wid) = wago_id {
            let clean_wid = wid.trim();
            if !clean_wid.is_empty() && clean_wid != "0" {
                if let Some(found) = self.by_wago_id.get(clean_wid) {
                    return Some(found);
                }
            }
        }

        let clean_name = folder_or_name.trim().to_lowercase();
        if let Some(found) = self.by_name.get(&clean_name) {
            return Some(found);
        }

        let dash_name = clean_name.replace('_', "-").replace(' ', "-");
        if let Some(found) = self.by_name.get(&dash_name) {
            return Some(found);
        }

        None
    }
}

// ----------------------------------------------------
// Tukui API Integration (https://api.tukui.org/v1)
// ----------------------------------------------------

pub async fn fetch_tukui_addons(state: &AppState) -> Result<Vec<TukuiAddon>, String> {
    if let Some(cached) = state.get_cached_tukui().await {
        return Ok(cached);
    }

    let res = state
        .http
        .get("https://api.tukui.org/v1/addons")
        .send()
        .await
        .map_err(|e| format!("Tukui API error: {}", e))?;

    if !res.status().is_success() {
        return Err(format!("Tukui API returned HTTP {}", res.status()));
    }

    let addons: Vec<TukuiAddon> = res
        .json()
        .await
        .map_err(|e| format!("Failed to parse Tukui addons JSON: {}", e))?;

    state.set_cached_tukui(addons.clone()).await;
    Ok(addons)
}

pub async fn fetch_tukui_addon(state: &AppState, slug: &str) -> Result<TukuiAddon, String> {
    let clean_slug = slug
        .trim()
        .trim_start_matches("tukui:")
        .trim_start_matches('/');

    let url = format!("https://api.tukui.org/v1/addon/{}", clean_slug);
    let res = state
        .http
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("Tukui API error: {}", e))?;

    if !res.status().is_success() {
        return Err(format!("Tukui addon '{}' not found (HTTP {})", clean_slug, res.status()));
    }

    let addon: TukuiAddon = res
        .json()
        .await
        .map_err(|e| format!("Failed to parse Tukui addon JSON: {}", e))?;

    Ok(addon)
}

// ----------------------------------------------------
// GitHub Search API Integration
// ----------------------------------------------------

pub async fn search_github_addons(
    state: &AppState,
    query: &str,
    token: Option<&str>,
) -> Result<Vec<WagoSearchResult>, String> {
    let clean_query = query.trim();
    if clean_query.is_empty() {
        return Ok(Vec::new());
    }

    let (headers, authenticated) = build_github_headers(token, None);

    let url = format!(
        "https://api.github.com/search/repositories?q={}+topic:wow-addon&sort=stars&order=desc&per_page=10",
        urlencoding(clean_query)
    );

    let res = state
        .http
        .get(&url)
        .headers(headers)
        .send()
        .await
        .map_err(|e| format!("GitHub Search error: {}", e))?;

    state.update_rate_limit(res.headers(), authenticated).await;

    if !res.status().is_success() {
        return Ok(Vec::new());
    }

    let json: Value = res
        .json()
        .await
        .map_err(|e| format!("Failed to parse GitHub search JSON: {}", e))?;

    let mut results = Vec::new();
    if let Some(items) = json["items"].as_array() {
        for item in items {
            let full_name = item["full_name"].as_str().unwrap_or("").to_string();
            let name = item["name"].as_str().unwrap_or("").to_string();
            let desc = item["description"].as_str().unwrap_or("GitHub WoW Addon").to_string();
            let author = item["owner"]["login"].as_str().unwrap_or("Unknown").to_string();
            let stars = item["stargazers_count"].as_u64().unwrap_or(0);
            let avatar = item["owner"]["avatar_url"].as_str().map(|s| s.to_string());

            if !full_name.is_empty() {
                results.push(WagoSearchResult {
                    name,
                    summary: desc,
                    slug: format!("github:{}", full_name),
                    author,
                    image_url: avatar,
                    downloads: Some(format!("⭐ {}", stars)),
                    updated_at: item["updated_at"].as_str().map(|s| s.to_string()),
                });
            }
        }
    }

    Ok(results)
}

// Combined Browse with Tukui + GitHub Catalogue + Wago
pub async fn browse_addons_combined(
    state: &AppState,
    page: u32,
    query: Option<String>,
    category: Option<String>,
    github_token: Option<&str>,
    game_flavor: Option<&str>,
) -> Result<Vec<WagoSearchResult>, String> {
    let mut combined: Vec<WagoSearchResult> = Vec::new();
    let q_str = query.as_deref().unwrap_or("").trim().to_lowercase();
    let active_flavor = crate::config::normalize_flavor_id(game_flavor);

    // 1. Check Tukui for matches (uses 15-min in-memory cache)
    if page == 1 {
        if let Ok(tukui_list) = fetch_tukui_addons(state).await {
            for t in tukui_list {
                let matches_q = q_str.is_empty()
                    || t.name.to_lowercase().contains(&q_str)
                    || t.slug.to_lowercase().contains(&q_str)
                    || t.small_desc.as_deref().unwrap_or("").to_lowercase().contains(&q_str);

                if matches_q {
                    combined.push(WagoSearchResult {
                        name: t.name,
                        summary: t.small_desc.unwrap_or_else(|| "Tukui/ElvUI community addon".to_string()),
                        slug: format!("tukui:{}", t.slug),
                        author: t.author,
                        image_url: t.logo_url,
                        downloads: Some("Tukui Official".to_string()),
                        updated_at: t.last_update,
                    });
                }
            }
        }
    }

    // 2. Search GitHub Catalogue (flavor-aware prioritization)
    let catalogue = get_addon_catalogue(state, github_token).await;
    if !q_str.is_empty() {
        let mut flavor_matches: Vec<&CatalogueEntry> = Vec::new();
        let mut other_matches: Vec<&CatalogueEntry> = Vec::new();
        for c in &catalogue {
            if c.name.to_lowercase().contains(&q_str)
                || c.description.as_deref().unwrap_or("").to_lowercase().contains(&q_str)
            {
                if catalogue_entry_supports_flavor(c, active_flavor) {
                    flavor_matches.push(c);
                } else {
                    other_matches.push(c);
                }
            }
        }
        for c in flavor_matches.into_iter().chain(other_matches).take(15) {
            combined.push(WagoSearchResult {
                name: c.name.clone(),
                summary: c.description.clone().unwrap_or_else(|| format!("Open source addon on GitHub: {}", c.full_name)),
                slug: format!("github:{}", c.full_name),
                author: c.full_name.split('/').next().unwrap_or("GitHub").to_string(),
                image_url: None,
                downloads: Some("GitHub".to_string()),
                updated_at: None,
            });
        }
    }

    // 3. GitHub Search API (if query provided and not too short)
    if !q_str.is_empty() && q_str.len() >= 3 && combined.len() < 10 {
        if let Ok(gh_results) = search_github_addons(state, &q_str, github_token).await {
            for g in gh_results {
                if !combined.iter().any(|existing| existing.slug.eq_ignore_ascii_case(&g.slug)) {
                    combined.push(g);
                }
            }
        }
    }

    // 4. Query Wago (if it works, merge its results)
    match browse_wago(state, page, query.clone(), category.clone()).await {
        Ok(wago_results) => {
            for w in wago_results {
                if !combined.iter().any(|existing| existing.name.eq_ignore_ascii_case(&w.name)) {
                    combined.push(w);
                }
            }
        }
        Err(err) => {
            log::warn!("Wago browse failed ({}), returning alternative catalog results", err);
        }
    }

    // If default page 1 and no query, ensure popular catalogue items are present if Wago was sparse
    if page == 1 && q_str.is_empty() && combined.len() < 10 {
        let popular_names = ["weakauras2", "bigwigs", "littlewigs", "plater-nameplates", "decursive", "mythicdungeontools", "raiderio-addon"];
        for pop in &popular_names {
            if let Some(c) = catalogue.iter().find(|entry| entry.name.to_lowercase() == *pop) {
                if !combined.iter().any(|item| item.name.to_lowercase() == c.name.to_lowercase()) {
                    combined.push(WagoSearchResult {
                        name: c.name.clone(),
                        summary: c.description.clone().unwrap_or_else(|| format!("GitHub repo: {}", c.full_name)),
                        slug: format!("github:{}", c.full_name),
                        author: c.full_name.split('/').next().unwrap_or("GitHub").to_string(),
                        image_url: None,
                        downloads: Some("GitHub".to_string()),
                        updated_at: None,
                    });
                }
            }
        }
    }

    Ok(combined)
}

pub async fn fetch_wago_details(
    state: &AppState,
    slug: &str,
    game_flavor: Option<&str>,
) -> Result<AddonDetails, String> {
    let clean_slug = slug
        .trim()
        .trim_start_matches("https://addons.wago.io/addons/")
        .trim_end_matches('/');

    let flavor = game_flavor.unwrap_or("retail").to_lowercase();

    // 1. Fetch Main Addon Details
    let main_url = format!("https://addons.wago.io/addons/{}", clean_slug);
    let res = state
        .http
        .get(&main_url)
        .header("X-Inertia", "true")
        .header("X-Inertia-Version", "c6db0d1fefc7506d695898e263277ce5")
        .send()
        .await
        .map_err(|e| format!("Failed to fetch Wago details: {}", e))?;

    if !res.status().is_success() {
        return Err(format!("Wago addon not found (HTTP {})", res.status()));
    }

    let json: Value = res
        .json()
        .await
        .map_err(|e| format!("Failed to parse Wago response: {}", e))?;

    let addon_obj = &json["props"]["addon"];
    let metadata_obj = &json["props"]["metadata"];
    let desc = json["props"]["description"]
        .as_str()
        .unwrap_or("")
        .to_string();

    let name = addon_obj["display_name"]
        .as_str()
        .unwrap_or(clean_slug)
        .to_string();
    let summary = addon_obj["summary"].as_str().unwrap_or("").to_string();
    let author = metadata_obj["owner"]
        .as_str()
        .unwrap_or("Wago Author")
        .to_string();
    let downloads = metadata_obj["download_count"].as_u64().map(|n| n.to_string());

    let mut primary_download_url = None;
    let mut latest_version_str = None;

    // 2. Fetch Full Versions History
    let versions_url = format!("https://addons.wago.io/addons/{}/versions", clean_slug);
    let mut versions = Vec::new();

    if let Ok(v_res) = state
        .http
        .get(&versions_url)
        .header("X-Inertia", "true")
        .header("X-Inertia-Version", "c6db0d1fefc7506d695898e263277ce5")
        .send()
        .await
    {
        if v_res.status().is_success() {
            if let Ok(v_json) = v_res.json::<Value>().await {
                if let Some(releases_data) = v_json["props"]["releases"]["data"].as_array() {
                    for r in releases_data {
                        let label = r["label"].as_str().unwrap_or("").to_string();
                        let dlink = r["download_link"].as_str().unwrap_or("").to_string();
                        if label.is_empty() || dlink.is_empty() {
                            continue;
                        }

                        let raw_stability = r["stability"].as_str().unwrap_or("stable");
                        let stability = match raw_stability.to_lowercase().as_str() {
                            "alpha" => "Alpha",
                            "beta" => "Beta",
                            _ => "Release",
                        };

                        let changelog = r["changelog"].as_str().map(|s| s.to_string());
                        let created_at = r["created_at"].as_str().map(|s| {
                            // Extract YYYY-MM-DD
                            s.split('T').next().unwrap_or(s).to_string()
                        });

                        // Detect game version compatibility across all 4 supported flavors
                        let mut game_version = "Retail".to_string();
                        let has_nonempty = |key: &str| -> bool {
                            r[key].as_array().map_or(false, |a| !a.is_empty())
                        };
                        if has_nonempty("supported_forever_patches") {
                            game_version = "WoW Forever".to_string();
                        } else if has_nonempty("supported_mop_patches")
                            || has_nonempty("supported_cata_patches")
                            || has_nonempty("supported_wotlk_patches")
                            || has_nonempty("supported_bc_patches")
                        {
                            game_version = "Classic Progression".to_string();
                        } else if has_nonempty("supported_classic_patches") {
                            game_version = "Classic Era".to_string();
                        }

                        let norm_flavor = crate::config::normalize_flavor_id(Some(&flavor));
                        let is_flavor_match = match norm_flavor {
                            "forever" => game_version == "WoW Forever",
                            "classic_era" => game_version == "Classic Era",
                            "classic" => {
                                game_version == "Classic Progression" || game_version == "Classic Era"
                            }
                            _ => game_version == "Retail",
                        };

                        if is_flavor_match && primary_download_url.is_none() {
                            primary_download_url = Some(dlink.clone());
                            latest_version_str = Some(label.clone());
                        }

                        versions.push(AddonVersion {
                            version: label,
                            game_version,
                            download_url: dlink,
                            release_date: created_at,
                            changelog,
                            stability: Some(stability.to_string()),
                        });
                    }
                }
            }
        }
    }

    // Strict flavor safety: do NOT silently fall back to Retail when another flavor was requested.

    // Fallback if /versions had no items: use recent_releases for the EXACT active flavor only
    if versions.is_empty() {
        let releases = &metadata_obj["recent_releases"];
        let norm_flavor = crate::config::normalize_flavor_id(Some(&flavor));
        let target_rel = match norm_flavor {
            "forever" => releases.get("forever"),
            "classic_era" => releases.get("classic"),
            "classic" => releases
                .get("mop")
                .or_else(|| releases.get("cata"))
                .or_else(|| releases.get("classic")),
            _ => releases.get("retail"),
        };
        if let Some(rel) = target_rel {
            if rel.is_object() {
                let label = rel["label"].as_str().unwrap_or("latest").to_string();
                let dlink = rel["download_link"].as_str().unwrap_or("").to_string();
                if !dlink.is_empty() {
                    primary_download_url = Some(dlink.clone());
                    latest_version_str = Some(label.clone());
                    versions.push(AddonVersion {
                        version: label,
                        game_version: crate::config::flavor_label(Some(norm_flavor)).to_string(),
                        download_url: dlink,
                        release_date: metadata_obj["last_update"].as_str().map(|s| s.to_string()),
                        changelog: rel["changelog"].as_str().map(|s| s.to_string()),
                        stability: Some("Release".to_string()),
                    });
                }
            }
        }
    }

    let mut screenshots = Vec::new();
    if let Some(imgs) = addon_obj["images"].as_array() {
        for img in imgs {
            if let Some(src) = img.as_str() {
                screenshots.push(src.to_string());
            }
        }
    }

    let thumbnail = addon_obj["thumbnail_image"]
        .as_str()
        .map(|s| s.to_string());

    let website = addon_obj["source_url"]
        .as_str()
        .or_else(|| addon_obj["website"].as_str())
        .map(|s| s.to_string());

    Ok(AddonDetails {
        id: format!("wago:{}", clean_slug),
        name,
        author,
        summary,
        description: desc,
        image_url: thumbnail,
        screenshots,
        versions,
        download_url: primary_download_url,
        website_url: website,
        source: "wago".to_string(),
        downloads,
        latest_version: latest_version_str,
    })
}

fn parse_wago_search_card(html: &str) -> Option<WagoSearchResult> {
    let slug = extract_between(html, "addons.wago.io/addons/", "\"")?;

    let title = extract_between(html, "<h3", "</h3>")
        .and_then(|s| s.split('>').last())
        .unwrap_or(&slug)
        .trim();

    let summary = extract_between(html, "<p", "</p>")
        .and_then(|s| s.split('>').last())
        .unwrap_or("")
        .trim();

    let author = extract_between(html, "Author:</strong>", "</span>")
        .unwrap_or("Community")
        .trim();

    let downloads = extract_between(html, "Downloads:</strong>", "</span>")
        .map(|s| s.trim().to_string());

    let img = extract_between(html, "src=", "\n")
        .or_else(|| extract_between(html, "src=\"", "\""))
        .map(|s| s.trim().to_string());

    Some(WagoSearchResult {
        name: html_escape::decode_html_entities(title).to_string(),
        summary: html_escape::decode_html_entities(summary).to_string(),
        slug: slug.to_string(),
        author: author.to_string(),
        image_url: img,
        downloads,
        updated_at: None,
    })
}

fn extract_between<'a>(src: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let start_idx = src.find(start)? + start.len();
    let rest = &src[start_idx..];
    let end_idx = rest.find(end)?;
    Some(&rest[..end_idx])
}

fn urlencoding(s: &str) -> String {
    let mut encoded = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.' || b == b'~' {
            encoded.push(b as char);
        } else {
            encoded.push_str(&format!("%{:02X}", b));
        }
    }
    encoded
}

mod html_escape {
    pub fn decode_html_entities(input: &str) -> String {
        input
            .replace("&amp;", "&")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&#039;", "'")
            .replace("&apos;", "'")
    }
}
