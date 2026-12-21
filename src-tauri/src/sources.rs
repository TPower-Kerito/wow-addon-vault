use chrono::Utc;
use reqwest::header::{ACCEPT, AUTHORIZATION, ETAG, HeaderMap, HeaderValue, IF_NONE_MATCH};
use reqwest::StatusCode;
use serde_json::Value;
use url::Url;

use crate::models::{
    Addon, AddonDetails, AddonVersion, CatalogueEntry, GitHubEtagEntry, TukuiAddon,
    WagoSearchResult, WowiFileDetails, WowiFileListItem,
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

pub fn github_avatar_url(repo: &str) -> Option<String> {
    let clean = repo.trim().trim_start_matches("github:").trim_matches('/');
    let owner = clean.split('/').next()?.trim();
    if owner.is_empty()
        || !owner
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return None;
    }
    Some(format!("https://github.com/{}.png?size=96", owner))
}

pub fn canonical_source_url(source: &str, target: &str) -> Option<String> {
    let clean = target.trim();
    if clean.is_empty() {
        return None;
    }
    match source.to_lowercase().as_str() {
        "wago" => {
            let slug = clean
                .trim_start_matches("wago:")
                .trim_start_matches("https://addons.wago.io/addons/")
                .trim_end_matches('/');
            if slug.is_empty() {
                None
            } else {
                Some(format!("https://addons.wago.io/addons/{}", slug))
            }
        }
        "github" => {
            let repo = clean.trim_start_matches("github:").trim_matches('/');
            if repo.is_empty() {
                None
            } else {
                Some(format!("https://github.com/{}", repo))
            }
        }
        "wowi" => {
            let id = clean.trim_start_matches("wowi:").trim();
            if id.is_empty() {
                None
            } else {
                Some(format!("https://www.wowinterface.com/downloads/info{}.html", id))
            }
        }
        "tukui" => {
            let slug = clean.trim_start_matches("tukui:").trim();
            if slug.eq_ignore_ascii_case("elvui") {
                Some("https://www.tukui.org/download.php?ui=elvui".to_string())
            } else if slug.eq_ignore_ascii_case("tukui") {
                Some("https://www.tukui.org/download.php?ui=tukui".to_string())
            } else if !slug.is_empty() {
                Some(format!("https://www.tukui.org/addons.php?id={}", slug))
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Builds a list of `AddonVersion` entries from a GitHub `/releases` JSON array
/// using filename-based flavor heuristics (no extra network calls per historical release).
pub fn build_github_versions_from_releases(
    releases: &[Value],
    game_flavor: &str,
) -> Vec<AddonVersion> {
    let norm_flavor = crate::config::normalize_flavor_id(Some(game_flavor));
    let flavor_lbl = crate::config::flavor_label(Some(norm_flavor)).to_string();
    let mut versions = Vec::new();

    for rel in releases {
        if rel["draft"].as_bool().unwrap_or(false) {
            continue;
        }
        let tag = match rel["tag_name"].as_str() {
            Some(t) if !t.trim().is_empty() => t.trim().to_string(),
            _ => continue,
        };

        let zip_assets: Vec<(String, String)> = rel["assets"]
            .as_array()
            .map(|assets| {
                assets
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
                    .collect()
            })
            .unwrap_or_default();

        let mut download_url: Option<String> = None;
        if !zip_assets.is_empty() {
            download_url = match norm_flavor {
                "forever" => zip_assets
                    .iter()
                    .find(|(n, _)| n.contains("forever"))
                    .map(|(_, u)| u.clone()),
                "classic_era" => zip_assets
                    .iter()
                    .find(|(n, _)| n.contains("vanilla") || n.contains("era") || n.contains("classic"))
                    .map(|(_, u)| u.clone()),
                "classic" => zip_assets
                    .iter()
                    .find(|(n, _)| {
                        n.contains("mists") || n.contains("mop") || n.contains("cata") || n.contains("classic")
                    })
                    .map(|(_, u)| u.clone()),
                _ => zip_assets
                    .iter()
                    .find(|(n, _)| n.contains("retail") || n.contains("mainline"))
                    .map(|(_, u)| u.clone()),
            };

            if download_url.is_none() {
                download_url = zip_assets
                    .iter()
                    .find(|(n, _)| !asset_has_explicit_other_flavor_tag(n, norm_flavor))
                    .map(|(_, u)| u.clone());
            }
        }

        let final_url = download_url
            .or_else(|| rel["zipball_url"].as_str().map(|s| s.to_string()))
            .unwrap_or_default();

        if final_url.is_empty() {
            continue;
        }

        let release_date = rel["published_at"]
            .as_str()
            .map(|s| s.split('T').next().unwrap_or(s).to_string());
        let changelog = rel["body"]
            .as_str()
            .map(|s| s.to_string())
            .filter(|s| !s.trim().is_empty());
        let tag_low = tag.to_lowercase();
        let stability = if tag_low.contains("alpha") {
            "Alpha"
        } else if rel["prerelease"].as_bool().unwrap_or(false) || tag_low.contains("beta") {
            "Beta"
        } else {
            "Release"
        };

        versions.push(AddonVersion {
            version: tag,
            game_version: flavor_lbl.clone(),
            download_url: final_url,
            release_date,
            changelog,
            stability: Some(stability.to_string()),
        });
    }

    versions
}

/// Fetches full GitHub repository details + complete release history (up to 25 releases)
/// and canonical `source_url`.
pub async fn fetch_github_details(
    state: &AppState,
    repo: &str,
    token: Option<&str>,
    game_flavor: Option<&str>,
) -> Result<AddonDetails, String> {
    let clean_repo = parse_github_repo(repo)?;
    let norm_flavor = crate::config::normalize_flavor_id(game_flavor);
    let flavor_lbl = crate::config::flavor_label(Some(norm_flavor)).to_string();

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
    let avatar = repo_json["owner"]["avatar_url"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    let stars = repo_json["stargazers_count"]
        .as_u64()
        .map(|s| format!("⭐ {}", format_download_count(s)));

    let canonical_url = canonical_source_url("github", &clean_repo);
    let homepage = repo_json["homepage"]
        .as_str()
        .map(|s| s.trim())
        .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
        .map(|s| s.to_string());
    let website_url = homepage.or_else(|| canonical_url.clone());

    let list_url = format!(
        "https://api.github.com/repos/{}/releases?per_page=25",
        clean_repo
    );
    let mut versions = Vec::new();
    let mut primary_download_url = None;
    let mut latest_version = None;

    if let Ok((_, Some(Value::Array(arr)))) = github_get_json(state, &list_url, token).await {
        versions = build_github_versions_from_releases(&arr, norm_flavor);
        // Use strict release.json matching on the primary stable release if available
        if let Some(best_rel) = select_release_for_channel(&arr, Some("release")) {
            let best_tag = best_rel["tag_name"].as_str().unwrap_or("").to_string();
            if let Ok(resolved_url) =
                resolve_github_release_download_url(state, best_rel, Some(norm_flavor), token).await
            {
                primary_download_url = Some(resolved_url.clone());
                if !best_tag.is_empty() {
                    latest_version = Some(best_tag.clone());
                    if let Some(v) = versions.iter_mut().find(|v| v.version == best_tag) {
                        v.download_url = resolved_url;
                    }
                }
            }
        }
    }

    if versions.is_empty() {
        let (ver, dl, date) =
            fetch_github_default_branch_fallback(state, &clean_repo, default_branch, token).await?;
        primary_download_url = Some(dl.clone());
        latest_version = Some(ver.clone());
        versions.push(AddonVersion {
            version: ver,
            game_version: flavor_lbl,
            download_url: dl,
            release_date: date,
            changelog: Some(
                "Tracked from default branch (no published GitHub Releases).".to_string(),
            ),
            stability: Some("Branch".to_string()),
        });
    } else if primary_download_url.is_none() {
        if let Some(first) = versions.first() {
            primary_download_url = Some(first.download_url.clone());
            latest_version = Some(first.version.clone());
        }
    }

    Ok(AddonDetails {
        id: format!("github:{}", clean_repo),
        name,
        author,
        summary: summary.clone(),
        description: summary,
        image_url: avatar,
        screenshots: Vec::new(),
        versions,
        download_url: primary_download_url,
        website_url,
        source_url: canonical_url,
        source: "github".to_string(),
        downloads: stars,
        latest_version,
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

// ----------------------------------------------------
// Wago.io Dynamic Inertia v2 Integration
// ----------------------------------------------------

/// Extracts the Inertia asset `version` hash from Wago HTML (`<script data-page="app" type="application/json">{...}</script>`
/// or legacy `data-page="..."` attribute).
pub fn extract_wago_inertia_version(html: &str) -> Option<String> {
    // 1. Inertia v2 script tag: <script data-page="app" type="application/json">{...}</script>
    if let Some(dp_pos) = html.find("data-page") {
        let after_dp = &html[dp_pos..];
        if let Some(tag_end) = after_dp.find('>') {
            let after_tag = &after_dp[tag_end + 1..];
            if let Some(close_script) = after_tag.find("</script>") {
                let json_str = after_tag[..close_script].trim();
                if json_str.starts_with('{') {
                    if let Ok(val) = serde_json::from_str::<Value>(json_str) {
                        if let Some(ver) = val["version"].as_str() {
                            if !ver.is_empty() {
                                return Some(ver.to_string());
                            }
                        }
                    }
                }
            }
        }
    }

    // 2. Legacy Inertia v1 attribute: data-page="{&quot;version&quot;:...}"
    if let Some(raw_attr) = extract_between(html, "data-page=\"", "\"") {
        let decoded = html_escape::decode_html_entities(raw_attr);
        if decoded.trim().starts_with('{') {
            if let Ok(val) = serde_json::from_str::<Value>(&decoded) {
                if let Some(ver) = val["version"].as_str() {
                    if !ver.is_empty() {
                        return Some(ver.to_string());
                    }
                }
            }
        }
    }

    None
}

async fn get_or_fetch_wago_version(
    state: &AppState,
    force_refresh: bool,
    location_url: Option<&str>,
) -> Result<String, String> {
    if !force_refresh {
        if let Some(cached) = state.get_wago_version().await {
            return Ok(cached);
        }
    }

    let bootstrap_url = location_url
        .filter(|u| u.starts_with("https://addons.wago.io"))
        .unwrap_or("https://addons.wago.io/");

    let res = state
        .http
        .get(bootstrap_url)
        .send()
        .await
        .map_err(|e| format!("Failed to bootstrap Wago Inertia version: {}", e))?;

    if !res.status().is_success() {
        return Err(format!("Wago bootstrap returned HTTP {}", res.status()));
    }

    let html = res
        .text()
        .await
        .map_err(|e| format!("Failed to read Wago bootstrap HTML: {}", e))?;

    let version = extract_wago_inertia_version(&html)
        .ok_or_else(|| "Could not extract Inertia version from Wago HTML".to_string())?;

    state.set_wago_version(version.clone()).await;
    Ok(version)
}

/// Performs a Wago Inertia GET request with automatic `409 Conflict` version refresh & single retry.
pub async fn wago_inertia_get(state: &AppState, url: &str) -> Result<Value, String> {
    let mut version = get_or_fetch_wago_version(state, false, None).await?;

    for attempt in 0..2 {
        let res = state
            .http
            .get(url)
            .header("X-Inertia", "true")
            .header("X-Inertia-Version", &version)
            .send()
            .await
            .map_err(|e| format!("Wago request failed: {}", e))?;

        if res.status() == StatusCode::CONFLICT && attempt == 0 {
            let loc = res
                .headers()
                .get("x-inertia-location")
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string());
            state.clear_wago_version().await;
            version = get_or_fetch_wago_version(state, true, loc.as_deref()).await?;
            continue;
        }

        if !res.status().is_success() {
            return Err(format!("Wago returned HTTP {}", res.status()));
        }

        let json: Value = res
            .json()
            .await
            .map_err(|e| format!("Failed to parse Wago Inertia JSON: {}", e))?;
        return Ok(json);
    }

    Err("Wago Inertia request failed after 409 version refresh".to_string())
}

pub fn format_download_count(count: u64) -> String {
    if count >= 1_000_000 {
        format!("{:.1}M", count as f64 / 1_000_000.0)
    } else if count >= 1_000 {
        format!("{:.1}K", count as f64 / 1_000.0)
    } else {
        count.to_string()
    }
}

/// Parses a structured Wago Inertia JSON addon item (`props.addons.data[]`).
pub fn parse_wago_addon_item(item: &Value) -> Option<WagoSearchResult> {
    if let Some(obj) = item.as_object() {
        let slug = obj.get("slug")?.as_str()?.trim().to_string();
        if slug.is_empty() {
            return None;
        }
        let name = obj
            .get("display_name")
            .and_then(|v| v.as_str())
            .unwrap_or(&slug)
            .trim()
            .to_string();
        let summary = obj
            .get("summary")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let author = obj
            .get("owner")
            .and_then(|v| v.as_str())
            .unwrap_or("Wago Author")
            .trim()
            .to_string();
        let image_url = obj
            .get("thumbnail_image")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
        let dl_count = obj.get("downloads").and_then(|v| v.as_u64());
        let downloads = dl_count.map(format_download_count);
        let updated_at = obj
            .get("updated")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        return Some(WagoSearchResult {
            name: html_escape::decode_html_entities(&name),
            summary: html_escape::decode_html_entities(&summary),
            slug,
            author,
            image_url,
            downloads,
            updated_at,
            source: Some("wago".to_string()),
            download_count: dl_count,
            flavor_compatible: Some(true),
        });
    }

    // Fallback if Wago ever returns an HTML string card
    if let Some(html) = item.as_str() {
        return parse_wago_search_card(html);
    }

    None
}

pub async fn fetch_wago_addon(
    state: &AppState,
    slug_or_url: &str,
    game_flavor: Option<&str>,
) -> Result<Addon, String> {
    let slug = slug_or_url
        .trim()
        .trim_start_matches("wago:")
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

    let canonical_slug = details.id.trim_start_matches("wago:").to_string();

    Ok(Addon {
        id: format!("wago:{}", canonical_slug),
        name: details.name,
        author: details.author,
        source: "wago".to_string(),
        repo: None,
        wago_slug: Some(canonical_slug),
        wowi_id: None,
        installed_version: None,
        latest_version: details.latest_version,
        has_update: true,
        folders: Vec::new(),
        download_url: details.download_url,
        summary: Some(details.summary),
        image_url: details.image_url,
        updated_at: details.versions.first().and_then(|v| v.release_date.clone()),
        ignored: None,
        release_channel: None,
        interface_versions: None,
        managed: true,
        fingerprint: None,
        hidden: false,
        last_check_error: None,
    })
}

pub async fn browse_wago(
    state: &AppState,
    page: u32,
    query: Option<String>,
    category: Option<String>,
    game_flavor: Option<&str>,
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
    if let Some(fl) = game_flavor {
        let wago_gv = match crate::config::normalize_flavor_id(Some(fl)) {
            "forever" => Some("forever"),
            "classic_era" => Some("classic"),
            "classic" => Some("mop"),
            _ => Some("retail"),
        };
        if let Some(gv) = wago_gv {
            url.push_str(&format!("&game_version={}", gv));
        }
    }

    let json = wago_inertia_get(state, &url).await?;

    let mut results = Vec::new();
    if let Some(items) = json["props"]["addons"]["data"].as_array() {
        for item in items {
            if let Some(parsed) = parse_wago_addon_item(item) {
                results.push(parsed);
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
    pub by_wowi_id: std::collections::HashMap<String, CatalogueEntry>,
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
            if let Some(wowi) = &entry.wowi_id {
                let clean_wowi = wowi.trim().to_string();
                if !clean_wowi.is_empty() && clean_wowi != "0" {
                    index.by_wowi_id.insert(clean_wowi, entry.clone());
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
        self.lookup_full(curse_id, wago_id, None, folder_or_name)
    }

    pub fn lookup_full(
        &self,
        curse_id: Option<&str>,
        wago_id: Option<&str>,
        wowi_id: Option<&str>,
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

        if let Some(wowi) = wowi_id {
            let clean_wowi = wowi.trim();
            if !clean_wowi.is_empty() && clean_wowi != "0" {
                if let Some(found) = self.by_wowi_id.get(clean_wowi) {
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
// WoWInterface API v4 Integration (https://api.mmoui.com/v4/game/WOW/)
// ----------------------------------------------------

/// Parses a WoWInterface addon ID from a numeric ID, `wowi:12345`,
/// `https://www.wowinterface.com/downloads/info12345-AddonName.html`,
/// `https://www.wowinterface.com/downloads/fileinfo.php?id=12345`,
/// or `https://api.mmoui.com/v4/game/WOW/filedetails/12345.json`.
pub fn parse_wowi_id(input: &str) -> Result<String, String> {
    let trimmed = input.trim().trim_start_matches("wowi:").trim();
    if trimmed.is_empty() {
        return Err("WoWInterface ID or URL cannot be empty.".to_string());
    }

    // 1. Pure numeric ID
    if trimmed.chars().all(|c| c.is_ascii_digit()) {
        return Ok(trimmed.to_string());
    }

    // 2. Parse URL
    let url_str = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else {
        format!("https://{}", trimmed)
    };

    if let Ok(parsed) = Url::parse(&url_str) {
        let host = parsed.host_str().unwrap_or("").to_lowercase();
        if host.contains("wowinterface.com") || host.contains("mmoui.com") {
            // Check query param ?id=12345
            for (k, v) in parsed.query_pairs() {
                if k.eq_ignore_ascii_case("id") && !v.is_empty() && v.chars().all(|c| c.is_ascii_digit()) {
                    return Ok(v.to_string());
                }
            }
            // Check path segments: info12345-Name.html, download12345-Name.html, 12345.json
            let path = parsed.path().to_lowercase();
            for prefix in ["info", "download", "filedetails/"] {
                if let Some(pos) = path.find(prefix) {
                    let rest = &path[pos + prefix.len()..];
                    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
                    if !digits.is_empty() {
                        return Ok(digits);
                    }
                }
            }
        }
    }

    Err("Invalid WoWInterface ID or URL. Use a numeric ID (e.g. '3826') or wowinterface.com URL.".to_string())
}

pub fn wowi_supports_flavor(game_versions: &[String], game_flavor: &str) -> bool {
    if game_versions.is_empty() {
        return false;
    }
    let norm = crate::config::normalize_flavor_id(Some(game_flavor));
    game_versions.iter().any(|v| {
        let t = v.trim();
        match norm {
            "forever" => t.starts_with("1.60") || t.starts_with("160"),
            "classic_era" => t.starts_with("1.15") || t.starts_with("1.14") || t.starts_with("1.13"),
            "classic" => t.starts_with("4.4") || t.starts_with("5.5") || t.starts_with("3.4") || t.starts_with("2.5"),
            _ => t.starts_with("13.") || t.starts_with("12.") || t.starts_with("11.") || t.starts_with("10."),
        }
    })
}

fn format_epoch_ms_date(ms: Option<i64>) -> Option<String> {
    let ts = ms?;
    let secs = if ts > 1_000_000_000_000 { ts / 1000 } else { ts };
    chrono::DateTime::from_timestamp(secs, 0).map(|dt| dt.format("%Y-%m-%d").to_string())
}

pub fn strip_bbcode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for c in input.chars() {
        if c == '[' {
            in_tag = true;
        } else if c == ']' && in_tag {
            in_tag = false;
        } else if !in_tag {
            out.push(c);
        }
    }
    out.trim().to_string()
}

pub async fn get_wowi_filelist(state: &AppState) -> Vec<WowiFileListItem> {
    if let Some(cached) = state.get_cached_wowi().await {
        return cached;
    }

    let cache_file = crate::config::get_app_dir().join("wowi_filelist_cache.json");
    let disk_valid = if cache_file.exists() {
        fs::metadata(&cache_file)
            .ok()
            .and_then(|m| {
                let len = m.len();
                m.modified()
                    .ok()
                    .and_then(|mod_time| SystemTime::now().duration_since(mod_time).ok())
                    .map(|elapsed| elapsed < Duration::from_secs(24 * 3600) && len > 1000)
            })
            .unwrap_or(false)
    } else {
        false
    };

    if disk_valid {
        if let Ok(content) = fs::read_to_string(&cache_file) {
            match serde_json::from_str::<Vec<WowiFileListItem>>(&content) {
                Ok(items) if !items.is_empty() => {
                    state.set_cached_wowi(items.clone()).await;
                    return items;
                }
                Err(e) => {
                    log::warn!("Failed to parse cached WoWInterface filelist.json: {}", e);
                }
                _ => {}
            }
        }
    }

    if let Ok(res) = state
        .http
        .get("https://api.mmoui.com/v4/game/WOW/filelist.json")
        .send()
        .await
    {
        if res.status().is_success() {
            if let Ok(text) = res.text().await {
                match serde_json::from_str::<Vec<WowiFileListItem>>(&text) {
                    Ok(items) if !items.is_empty() => {
                        let _ = fs::write(&cache_file, &text);
                        state.set_cached_wowi(items.clone()).await;
                        return items;
                    }
                    Err(e) => {
                        log::warn!("Failed to deserialize WoWInterface filelist.json: {}", e);
                    }
                    _ => {}
                }
            }
        }
    }

    // Fallback to stale disk cache if network failed
    if cache_file.exists() {
        if let Ok(content) = fs::read_to_string(&cache_file) {
            if let Ok(items) = serde_json::from_str::<Vec<WowiFileListItem>>(&content) {
                state.set_cached_wowi(items.clone()).await;
                return items;
            }
        }
    }

    Vec::new()
}

pub async fn fetch_wowi_details(
    state: &AppState,
    id_or_url: &str,
    game_flavor: Option<&str>,
) -> Result<AddonDetails, String> {
    let wowi_id = parse_wowi_id(id_or_url)?;
    let url = format!("https://api.mmoui.com/v4/game/WOW/filedetails/{}.json", wowi_id);

    let res = state
        .http
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("WoWInterface request failed: {}", e))?;

    if !res.status().is_success() {
        return Err(format!("WoWInterface addon '{}' not found (HTTP {})", wowi_id, res.status()));
    }

    let list: Vec<WowiFileDetails> = res
        .json()
        .await
        .map_err(|e| format!("Failed to parse WoWInterface filedetails JSON: {}", e))?;

    let d = list
        .into_iter()
        .next()
        .ok_or_else(|| format!("WoWInterface returned empty details for ID {}", wowi_id))?;

    let download_url = d
        .download_uri
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("WoWInterface addon '{}' has no download URI.", d.title))?;

    let release_date = format_epoch_ms_date(d.last_update);
    let description = d
        .description
        .as_deref()
        .map(strip_bbcode)
        .unwrap_or_default();
    let summary = description
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("WoWInterface community addon")
        .chars()
        .take(180)
        .collect::<String>();
    let changelog = d
        .change_log
        .as_deref()
        .map(strip_bbcode)
        .filter(|s| !s.is_empty());

    let image_url = d
        .images
        .first()
        .and_then(|img| img.thumb_url.clone().or_else(|| img.image_url.clone()));
    let screenshots: Vec<String> = d
        .images
        .iter()
        .filter_map(|img| img.image_url.clone().or_else(|| img.thumb_url.clone()))
        .collect();

    let flavor_lbl = crate::config::flavor_label(game_flavor).to_string();
    let canonical_url = canonical_source_url("wowi", &d.id.to_string());
    let website_url = d
        .file_info_uri
        .filter(|s| !s.trim().is_empty())
        .or_else(|| canonical_url.clone());

    // Enrich game_version label from cached filelist if available
    let game_version_label = if let Some(cached) = state.get_cached_wowi().await {
        cached
            .iter()
            .find(|item| item.id == d.id)
            .filter(|item| !item.game_versions.is_empty())
            .map(|item| format!("{} ({})", flavor_lbl, item.game_versions.join(", ")))
            .unwrap_or_else(|| flavor_lbl.clone())
    } else {
        flavor_lbl
    };

    let clean_version = decode_html_entities(&d.version);

    Ok(AddonDetails {
        id: format!("wowi:{}", d.id),
        name: decode_html_entities(&d.title),
        author: if d.author.trim().is_empty() {
            "WoWInterface Author".to_string()
        } else {
            decode_html_entities(&d.author)
        },
        summary,
        description,
        image_url,
        screenshots,
        versions: vec![AddonVersion {
            version: clean_version.clone(),
            game_version: game_version_label,
            download_url: download_url.clone(),
            release_date,
            changelog,
            stability: Some("Release".to_string()),
        }],
        download_url: Some(download_url),
        website_url,
        source_url: canonical_url,
        source: "wowi".to_string(),
        downloads: Some(format_download_count(d.downloads)),
        latest_version: Some(clean_version),
    })
}

pub async fn fetch_wowi_addon(
    state: &AppState,
    id_or_url: &str,
    game_flavor: Option<&str>,
) -> Result<Addon, String> {
    let wowi_id = parse_wowi_id(id_or_url)?;
    let details = fetch_wowi_details(state, &wowi_id, game_flavor).await?;

    Ok(Addon {
        id: format!("wowi:{}", wowi_id),
        name: details.name,
        author: details.author,
        source: "wowi".to_string(),
        repo: None,
        wago_slug: None,
        wowi_id: Some(wowi_id),
        installed_version: None,
        latest_version: details.latest_version,
        has_update: true,
        folders: Vec::new(),
        download_url: details.download_url,
        summary: Some(details.summary),
        image_url: details.image_url,
        updated_at: details.versions.first().and_then(|v| v.release_date.clone()),
        ignored: None,
        release_channel: None,
        interface_versions: None,
        managed: true,
        fingerprint: None,
        hidden: false,
        last_check_error: None,
    })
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
                    source: Some("github".to_string()),
                    download_count: Some(stars * 100),
                    flavor_compatible: Some(true),
                });
            }
        }
    }

    Ok(results)
}

fn normalize_title_key(name: &str) -> String {
    name.to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect()
}

fn source_richness_score(item: &WagoSearchResult) -> i64 {
    let mut score = 0i64;
    if item.image_url.is_some() {
        score += 40;
    }
    if item.download_count.unwrap_or(0) > 0 {
        score += 30;
    }
    if !item.summary.trim().is_empty() && !item.summary.starts_with("Open source addon on GitHub:") {
        score += 20;
    }
    match item.source.as_deref().unwrap_or("") {
        "wago" => score += 15,
        "tukui" => score += 20,
        "wowi" => score += 10,
        _ => score += 5,
    }
    score
}

/// Deduplicates search results across Wago, WoWInterface, Tukui, and GitHub,
/// merging richer metadata (icons/downloads) and ranking cleanly by relevance, popularity, or recency.
pub fn deduplicate_and_rank_results(
    items: Vec<WagoSearchResult>,
    query: &str,
    sort_by: &str,
) -> Vec<WagoSearchResult> {
    let mut by_key: std::collections::HashMap<String, WagoSearchResult> =
        std::collections::HashMap::new();

    for item in items {
        let key = normalize_title_key(&item.name);
        if key.is_empty() {
            continue;
        }
        if let Some(existing) = by_key.get_mut(&key) {
            // Keep the richer entry as primary, merging missing icon/downloads from the other
            if source_richness_score(&item) > source_richness_score(existing) {
                let mut winner = item;
                if winner.image_url.is_none() {
                    winner.image_url = existing.image_url.clone();
                }
                if winner.download_count.is_none() {
                    winner.download_count = existing.download_count;
                }
                if winner.downloads.is_none() {
                    winner.downloads = existing.downloads.clone();
                }
                *existing = winner;
            } else {
                if existing.image_url.is_none() && item.image_url.is_some() {
                    existing.image_url = item.image_url;
                }
                if existing.download_count.is_none() && item.download_count.is_some() {
                    existing.download_count = item.download_count;
                }
            }
        } else {
            by_key.insert(key, item);
        }
    }

    let q_low = query.trim().to_lowercase();
    let mut list: Vec<WagoSearchResult> = by_key.into_values().collect();

    match sort_by.to_lowercase().as_str() {
        "popularity" => {
            list.sort_by(|a, b| {
                let da = a.download_count.unwrap_or(0);
                let db = b.download_count.unwrap_or(0);
                db.cmp(&da)
                    .then_with(|| b.flavor_compatible.unwrap_or(true).cmp(&a.flavor_compatible.unwrap_or(true)))
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            });
        }
        "updated" => {
            list.sort_by(|a, b| {
                let ua = a.updated_at.as_deref().unwrap_or("");
                let ub = b.updated_at.as_deref().unwrap_or("");
                ub.cmp(ua)
                    .then_with(|| b.download_count.unwrap_or(0).cmp(&a.download_count.unwrap_or(0)))
            });
        }
        _ => {
            // Relevance ranking: exact/prefix match + flavor compatibility + popularity + richness
            let score_item = |item: &WagoSearchResult| -> i64 {
                let mut score = source_richness_score(item);
                let name_low = item.name.to_lowercase();
                if !q_low.is_empty() {
                    if name_low == q_low {
                        score += 1000;
                    } else if name_low.starts_with(&q_low) {
                        score += 500;
                    } else if name_low.contains(&q_low) {
                        score += 250;
                    }
                }
                if item.flavor_compatible.unwrap_or(true) {
                    score += 150;
                }
                let dls = item.download_count.unwrap_or(0);
                if dls > 0 {
                    score += ((dls as f64).log10() * 20.0) as i64;
                }
                score
            };

            list.sort_by(|a, b| {
                score_item(b)
                    .cmp(&score_item(a))
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            });
        }
    }

    list
}

// Unified, Deduplicated & Ranked Browse across Wago + WoWInterface + Tukui + GitHub Catalogue
pub async fn browse_addons_combined(
    state: &AppState,
    page: u32,
    query: Option<String>,
    category: Option<String>,
    github_token: Option<&str>,
    game_flavor: Option<&str>,
    source_filter: Option<&str>,
    sort_by: Option<&str>,
) -> Result<Vec<WagoSearchResult>, String> {
    let mut combined: Vec<WagoSearchResult> = Vec::new();
    let q_str = query.as_deref().unwrap_or("").trim().to_lowercase();
    let active_flavor = crate::config::normalize_flavor_id(game_flavor);
    let src_filter = source_filter.unwrap_or("all").to_lowercase();
    let sort_mode = sort_by.unwrap_or("relevance");

    let want = |s: &str| src_filter == "all" || src_filter == s;

    // 1. Wago.io (structured Inertia v2 JSON)
    if want("wago") {
        match browse_wago(state, page, query.clone(), category.clone(), Some(active_flavor)).await {
            Ok(wago_results) => combined.extend(wago_results),
            Err(err) => {
                log::warn!("Wago browse failed ({}), continuing with other sources", err);
            }
        }
    }

    // 2. Tukui Official (15-min in-memory cache, page 1 only)
    if page == 1 && want("tukui") {
        if let Ok(tukui_list) = fetch_tukui_addons(state).await {
            for t in tukui_list {
                let matches_q = q_str.is_empty()
                    || t.name.to_lowercase().contains(&q_str)
                    || t.slug.to_lowercase().contains(&q_str)
                    || t.small_desc.as_deref().unwrap_or("").to_lowercase().contains(&q_str);

                if matches_q {
                    combined.push(WagoSearchResult {
                        name: t.name,
                        summary: t
                            .small_desc
                            .unwrap_or_else(|| "Tukui/ElvUI community addon".to_string()),
                        slug: format!("tukui:{}", t.slug),
                        author: t.author,
                        image_url: t.logo_url,
                        downloads: Some("Tukui Official".to_string()),
                        updated_at: t.last_update,
                        source: Some("tukui".to_string()),
                        download_count: Some(500_000),
                        flavor_compatible: Some(true),
                    });
                }
            }
        }
    }

    // 3. WoWInterface (`filelist.json` 24h disk + 1h memory cache)
    if want("wowi") {
        let wowi_list = get_wowi_filelist(state).await;
        let mut wowi_matches: Vec<&WowiFileListItem> = wowi_list
            .iter()
            .filter(|item| {
                if item.title.trim().is_empty() {
                    return false;
                }
                // Strictly enforce active flavor compatibility (excludes Classic-only & ancient 6.x-9.x/null on Retail)
                if !wowi_supports_flavor(&item.game_versions, active_flavor) {
                    return false;
                }
                if q_str.is_empty() {
                    true
                } else {
                    let decoded_title = decode_html_entities(&item.title).to_lowercase();
                    let decoded_author = decode_html_entities(&item.author).to_lowercase();
                    decoded_title.contains(&q_str) || decoded_author.contains(&q_str)
                }
            })
            .collect();

        wowi_matches.sort_by(|a, b| b.downloads.cmp(&a.downloads));

        let per_page = if src_filter == "wowi" { 24usize } else { 12usize };
        let skip = ((page.saturating_sub(1)) as usize) * per_page;
        for item in wowi_matches.into_iter().skip(skip).take(per_page) {
            let clean_ver = decode_html_entities(item.version.trim());
            let gv_summary = if item.game_versions.is_empty() {
                if clean_ver.is_empty() {
                    "WoWInterface addon".to_string()
                } else {
                    format!("WoWInterface • v{}", clean_ver)
                }
            } else {
                format!(
                    "WoWInterface • v{} • Patches: {}",
                    clean_ver,
                    item.game_versions.join(", ")
                )
            };
            combined.push(WagoSearchResult {
                name: decode_html_entities(item.title.trim()),
                summary: gv_summary,
                slug: format!("wowi:{}", item.id),
                author: if item.author.trim().is_empty() {
                    "WoWInterface Author".to_string()
                } else {
                    decode_html_entities(item.author.trim())
                },
                image_url: None,
                downloads: Some(format_download_count(item.downloads)),
                updated_at: format_epoch_ms_date(item.last_update),
                source: Some("wowi".to_string()),
                download_count: Some(item.downloads),
                flavor_compatible: Some(true),
            });
        }
    }

    // 4. Open GitHub Addon Catalogue (`addons.csv` 24h disk + 1h memory cache)
    if want("github") {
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
            let per_page = 15usize;
            let skip = ((page.saturating_sub(1)) as usize) * per_page;
            for c in flavor_matches
                .into_iter()
                .chain(other_matches)
                .skip(skip)
                .take(per_page)
            {
                let compat = catalogue_entry_supports_flavor(c, active_flavor);
                combined.push(WagoSearchResult {
                    name: c.name.clone(),
                    summary: c.description.clone().unwrap_or_else(|| {
                        format!("Open source addon on GitHub: {}", c.full_name)
                    }),
                    slug: format!("github:{}", c.full_name),
                    author: c.full_name.split('/').next().unwrap_or("GitHub").to_string(),
                    image_url: github_avatar_url(&c.full_name),
                    downloads: Some("GitHub".to_string()),
                    updated_at: None,
                    source: Some("github".to_string()),
                    download_count: None,
                    flavor_compatible: Some(compat),
                });
            }

            // Optional GitHub Search API fallback if very few results
            if page == 1 && q_str.len() >= 3 && combined.len() < 8 {
                if let Ok(gh_results) = search_github_addons(state, &q_str, github_token).await {
                    combined.extend(gh_results);
                }
            }
        } else if src_filter == "github" {
            // Paginate across the full GitHub addons.csv catalogue when browsing the GitHub tab
            let mut compat_entries: Vec<&CatalogueEntry> = Vec::new();
            let mut other_entries: Vec<&CatalogueEntry> = Vec::new();
            for c in &catalogue {
                if catalogue_entry_supports_flavor(c, active_flavor) {
                    compat_entries.push(c);
                } else {
                    other_entries.push(c);
                }
            }

            let popular_boost = |name: &str| -> u8 {
                match name.to_lowercase().as_str() {
                    "weakauras2" | "bigwigs" | "littlewigs" | "plater-nameplates"
                    | "decursive" | "mythicdungeontools" | "raiderio-addon"
                    | "details-damage-meter" | "dbm-retail" | "cell" | "baganator" => 0,
                    _ => 1,
                }
            };

            let sort_entries = |list: &mut Vec<&CatalogueEntry>| {
                list.sort_by(|a, b| {
                    popular_boost(&a.name)
                        .cmp(&popular_boost(&b.name))
                        .then_with(|| b.has_release_json.cmp(&a.has_release_json))
                        .then_with(|| {
                            b.description
                                .as_deref()
                                .map_or(false, |d| !d.trim().is_empty())
                                .cmp(&a.description.as_deref().map_or(false, |d| !d.trim().is_empty()))
                        })
                        .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                });
            };

            sort_entries(&mut compat_entries);
            sort_entries(&mut other_entries);

            let per_page = 24usize;
            let skip = ((page.saturating_sub(1)) as usize) * per_page;
            for c in compat_entries
                .into_iter()
                .chain(other_entries)
                .skip(skip)
                .take(per_page)
            {
                let compat = catalogue_entry_supports_flavor(c, active_flavor);
                combined.push(WagoSearchResult {
                    name: c.name.clone(),
                    summary: c
                        .description
                        .clone()
                        .unwrap_or_else(|| format!("Open source addon on GitHub: {}", c.full_name)),
                    slug: format!("github:{}", c.full_name),
                    author: c.full_name.split('/').next().unwrap_or("GitHub").to_string(),
                    image_url: github_avatar_url(&c.full_name),
                    downloads: Some("GitHub".to_string()),
                    updated_at: None,
                    source: Some("github".to_string()),
                    download_count: None,
                    flavor_compatible: Some(compat),
                });
            }
        } else if page == 1 {
            // Popular GitHub catalogue entries on default unified "All Sources" page 1
            let popular_names = [
                "weakauras2",
                "bigwigs",
                "littlewigs",
                "plater-nameplates",
                "decursive",
                "mythicdungeontools",
                "raiderio-addon",
            ];
            for pop in &popular_names {
                if let Some(c) = catalogue.iter().find(|entry| entry.name.to_lowercase() == *pop) {
                    let compat = catalogue_entry_supports_flavor(c, active_flavor);
                    combined.push(WagoSearchResult {
                        name: c.name.clone(),
                        summary: c
                            .description
                            .clone()
                            .unwrap_or_else(|| format!("GitHub repo: {}", c.full_name)),
                        slug: format!("github:{}", c.full_name),
                        author: c.full_name.split('/').next().unwrap_or("GitHub").to_string(),
                        image_url: github_avatar_url(&c.full_name),
                        downloads: Some("GitHub".to_string()),
                        updated_at: None,
                        source: Some("github".to_string()),
                        download_count: None,
                        flavor_compatible: Some(compat),
                    });
                }
            }
        }
    }

    Ok(deduplicate_and_rank_results(combined, &q_str, sort_mode))
}

#[derive(Debug, Clone)]
pub struct WagoReleaseEntry {
    pub version: AddonVersion,
    pub matches_active_flavor: bool,
    pub is_stable: bool,
    pub created_at_raw: String,
}

fn extract_patch_list(val: &Value) -> Vec<String> {
    val.as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// Parses a single Wago `/versions` release JSON object, evaluating every `supported_*_patches`
/// array independently so multi-flavor builds (e.g. Retail + WoW Forever in the same zip,
/// like VuhDo, BuffReminders, and Targeted Spells) match Retail reliably while Forever-only
/// releases are strictly rejected on Retail.
pub fn parse_wago_release_entry(r: &Value, game_flavor: &str) -> Option<WagoReleaseEntry> {
    let label = r["label"].as_str().unwrap_or("").trim().to_string();
    let dlink = r["download_link"].as_str().unwrap_or("").trim().to_string();
    if label.is_empty() || dlink.is_empty() {
        return None;
    }

    let raw_stability = r["stability"].as_str().unwrap_or("stable");
    let stability = match raw_stability.to_lowercase().as_str() {
        "alpha" => "Alpha",
        "beta" => "Beta",
        _ => "Release",
    };
    let is_stable = stability == "Release";

    let changelog = r["changelog"].as_str().map(|s| s.to_string());
    let created_at_raw = r["created_at"].as_str().unwrap_or("").to_string();
    let created_at = if created_at_raw.is_empty() {
        None
    } else {
        Some(created_at_raw.split('T').next().unwrap_or(&created_at_raw).to_string())
    };

    let retail_patches = extract_patch_list(&r["supported_retail_patches"]);
    let forever_patches = extract_patch_list(&r["supported_forever_patches"]);
    let classic_patches = extract_patch_list(&r["supported_classic_patches"]);
    let mop_patches = extract_patch_list(&r["supported_mop_patches"]);
    let cata_patches = extract_patch_list(&r["supported_cata_patches"]);
    let wotlk_patches = extract_patch_list(&r["supported_wotlk_patches"]);
    let bc_patches = extract_patch_list(&r["supported_bc_patches"]);

    let supports_retail = !retail_patches.is_empty();
    let supports_forever = !forever_patches.is_empty();
    let supports_classic_era = !classic_patches.is_empty();
    let supports_classic_prog = !mop_patches.is_empty()
        || !cata_patches.is_empty()
        || !wotlk_patches.is_empty()
        || !bc_patches.is_empty();
    let any_tagged =
        supports_retail || supports_forever || supports_classic_era || supports_classic_prog;

    let norm_flavor = crate::config::normalize_flavor_id(Some(game_flavor));
    let matches_active_flavor = match norm_flavor {
        "forever" => supports_forever,
        "classic_era" => supports_classic_era,
        "classic" => supports_classic_prog || supports_classic_era,
        _ => supports_retail || !any_tagged,
    };

    // Build readable game_version badge, prioritizing the active flavor first
    let mut tags: Vec<String> = Vec::new();
    let push_retail = |tags: &mut Vec<String>| {
        if supports_retail {
            if let Some(p) = retail_patches.last() {
                tags.push(format!("Retail ({})", p));
            } else {
                tags.push("Retail".to_string());
            }
        }
    };
    let push_forever = |tags: &mut Vec<String>| {
        if supports_forever {
            if let Some(p) = forever_patches.last() {
                tags.push(format!("WoW Forever ({})", p));
            } else {
                tags.push("WoW Forever".to_string());
            }
        }
    };
    let push_classic_prog = |tags: &mut Vec<String>| {
        if supports_classic_prog {
            let patch = mop_patches
                .last()
                .or_else(|| cata_patches.last())
                .or_else(|| wotlk_patches.last())
                .or_else(|| bc_patches.last());
            if let Some(p) = patch {
                tags.push(format!("Classic ({})", p));
            } else {
                tags.push("Classic Progression".to_string());
            }
        }
    };
    let push_classic_era = |tags: &mut Vec<String>| {
        if supports_classic_era {
            if let Some(p) = classic_patches.last() {
                tags.push(format!("Classic Era ({})", p));
            } else {
                tags.push("Classic Era".to_string());
            }
        }
    };

    match norm_flavor {
        "forever" => {
            push_forever(&mut tags);
            push_retail(&mut tags);
            push_classic_prog(&mut tags);
            push_classic_era(&mut tags);
        }
        "classic_era" => {
            push_classic_era(&mut tags);
            push_classic_prog(&mut tags);
            push_retail(&mut tags);
            push_forever(&mut tags);
        }
        "classic" => {
            push_classic_prog(&mut tags);
            push_classic_era(&mut tags);
            push_retail(&mut tags);
            push_forever(&mut tags);
        }
        _ => {
            push_retail(&mut tags);
            push_classic_prog(&mut tags);
            push_classic_era(&mut tags);
            push_forever(&mut tags);
        }
    }

    let game_version = if tags.is_empty() {
        "Retail".to_string()
    } else {
        tags.join(" • ")
    };

    Some(WagoReleaseEntry {
        version: AddonVersion {
            version: label,
            game_version,
            download_url: dlink,
            release_date: created_at,
            changelog,
            stability: Some(stability.to_string()),
        },
        matches_active_flavor,
        is_stable,
        created_at_raw,
    })
}

/// Selects the best Wago release matching the active flavor (preferring newest stable,
/// falling back to newest matching beta/alpha if no stable exists).
pub fn select_best_wago_release(entries: &[WagoReleaseEntry]) -> Option<&WagoReleaseEntry> {
    entries
        .iter()
        .find(|e| e.matches_active_flavor && e.is_stable)
        .or_else(|| entries.iter().find(|e| e.matches_active_flavor))
}

pub async fn fetch_wago_details(
    state: &AppState,
    slug: &str,
    game_flavor: Option<&str>,
) -> Result<AddonDetails, String> {
    let clean_slug = slug
        .trim()
        .trim_start_matches("wago:")
        .trim_start_matches("https://addons.wago.io/addons/")
        .trim_end_matches('/');

    let norm_flavor = crate::config::normalize_flavor_id(game_flavor);

    // 1. Fetch Main Addon Details via dynamic Inertia v2
    let main_url = format!("https://addons.wago.io/addons/{}", clean_slug);
    let json = wago_inertia_get(state, &main_url).await?;

    let addon_obj = &json["props"]["addon"];
    let metadata_obj = &json["props"]["metadata"];
    let desc = json["props"]["description"]
        .as_str()
        .unwrap_or("")
        .to_string();

    let canonical_slug = addon_obj["slug"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(clean_slug);
    let name = addon_obj["display_name"]
        .as_str()
        .unwrap_or(canonical_slug)
        .to_string();
    let summary = addon_obj["summary"].as_str().unwrap_or("").to_string();
    let author = metadata_obj["owner"]
        .as_str()
        .unwrap_or("Wago Author")
        .to_string();
    let downloads = metadata_obj["download_count"]
        .as_u64()
        .map(format_download_count);

    let mut primary_download_url = None;
    let mut latest_version_str = None;

    // 2. Fetch Full Versions History via dynamic Inertia v2
    let versions_url = format!("https://addons.wago.io/addons/{}/versions", canonical_slug);
    let mut parsed_entries: Vec<WagoReleaseEntry> = Vec::new();

    if let Ok(v_json) = wago_inertia_get(state, &versions_url).await {
        if let Some(releases_data) = v_json["props"]["releases"]["data"].as_array() {
            for r in releases_data {
                if let Some(entry) = parse_wago_release_entry(r, norm_flavor) {
                    parsed_entries.push(entry);
                }
            }
        }
    }

    // Ensure newest releases appear first when ISO-8601 timestamps are present
    if parsed_entries.iter().any(|e| !e.created_at_raw.is_empty()) {
        parsed_entries.sort_by(|a, b| b.created_at_raw.cmp(&a.created_at_raw));
    }

    if let Some(best) = select_best_wago_release(&parsed_entries) {
        primary_download_url = Some(best.version.download_url.clone());
        latest_version_str = Some(best.version.version.clone());
    }

    let mut versions: Vec<AddonVersion> =
        parsed_entries.into_iter().map(|e| e.version).collect();

    // Strict flavor safety: if /versions had no matching release for the active flavor,
    // check metadata.recent_releases for the EXACT active flavor only (never cross-flavor fallback).
    if primary_download_url.is_none() {
        let releases = &metadata_obj["recent_releases"];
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
                    if !versions.iter().any(|v| v.version == label && v.download_url == dlink) {
                        versions.insert(
                            0,
                            AddonVersion {
                                version: label,
                                game_version: crate::config::flavor_label(Some(norm_flavor))
                                    .to_string(),
                                download_url: dlink,
                                release_date: metadata_obj["last_update"]
                                    .as_str()
                                    .map(|s| s.to_string()),
                                changelog: rel["changelog"].as_str().map(|s| s.to_string()),
                                stability: Some("Release".to_string()),
                            },
                        );
                    }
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
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.to_string());

    let canonical_url = canonical_source_url("wago", canonical_slug);
    let website = addon_obj["source_url"]
        .as_str()
        .or_else(|| addon_obj["website"].as_str())
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.to_string())
        .or_else(|| canonical_url.clone());

    Ok(AddonDetails {
        id: format!("wago:{}", canonical_slug),
        name,
        author,
        summary,
        description: desc,
        image_url: thumbnail,
        screenshots,
        versions,
        download_url: primary_download_url,
        website_url: website,
        source_url: canonical_url,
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
        source: Some("wago".to_string()),
        download_count: None,
        flavor_compatible: Some(true),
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

pub fn decode_html_entities(input: &str) -> String {
    html_escape::decode_html_entities(input)
}

mod html_escape {
    pub fn decode_html_entities(input: &str) -> String {
        if !input.contains('&') {
            return input.to_string();
        }
        let mut out = String::with_capacity(input.len());
        let bytes = input.as_bytes();
        let mut i = 0;

        while i < bytes.len() {
            if bytes[i] == b'&' {
                if let Some(rel_semi) = input[i..].find(';') {
                    if rel_semi > 1 && rel_semi <= 12 {
                        let entity = &input[i + 1..i + rel_semi];
                        let decoded: Option<char> = if let Some(hex_str) =
                            entity.strip_prefix("#x").or_else(|| entity.strip_prefix("#X"))
                        {
                            u32::from_str_radix(hex_str, 16)
                                .ok()
                                .and_then(char::from_u32)
                        } else if let Some(dec_str) = entity.strip_prefix('#') {
                            dec_str.parse::<u32>().ok().and_then(char::from_u32)
                        } else {
                            match entity {
                                "amp" => Some('&'),
                                "lt" => Some('<'),
                                "gt" => Some('>'),
                                "quot" => Some('"'),
                                "apos" => Some('\''),
                                "nbsp" => Some(' '),
                                _ => None,
                            }
                        };

                        if let Some(ch) = decoded {
                            out.push(ch);
                            i += rel_semi + 1;
                            continue;
                        }
                    }
                }
            }

            if let Some(ch) = input[i..].chars().next() {
                out.push(ch);
                i += ch.len_utf8();
            } else {
                break;
            }
        }

        out
    }
}
