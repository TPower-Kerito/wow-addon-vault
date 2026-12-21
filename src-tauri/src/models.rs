use std::collections::HashMap;
use serde::{Deserialize, Deserializer, Serialize};

fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    T: Default + Deserialize<'de>,
    D: Deserializer<'de>,
{
    let opt = Option::deserialize(deserializer)?;
    Ok(opt.unwrap_or_default())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub wow_path: String,
    #[serde(default)]
    pub wow_root_path: Option<String>,
    #[serde(default)]
    pub flavor_paths: HashMap<String, String>,
    pub github_token: Option<String>,
    pub details_view_mode: Option<String>, // "full" or "drawer"
    pub game_flavor: Option<String>,       // "retail", "forever", "classic_era", "classic"
    #[serde(default)]
    pub auto_update_addons: Option<bool>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            wow_path: String::new(),
            wow_root_path: None,
            flavor_paths: HashMap::new(),
            github_token: None,
            details_view_mode: Some("full".to_string()),
            game_flavor: Some("retail".to_string()),
            auto_update_addons: Some(false),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlavorInfo {
    pub id: String,
    pub label: String,
    pub folder_name: String,
    pub version_hint: String,
    pub resolved_path: Option<String>,
    pub addons_path: Option<String>,
    pub detected: bool,
    pub is_override: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Addon {
    pub id: String,
    pub name: String,
    pub author: String,
    pub source: String, // "github", "wago", "tukui", "wowi", or "local"
    pub repo: Option<String>,
    pub wago_slug: Option<String>,
    #[serde(default)]
    pub wowi_id: Option<String>,
    pub installed_version: Option<String>,
    pub latest_version: Option<String>,
    pub has_update: bool,
    pub folders: Vec<String>,
    pub download_url: Option<String>,
    pub summary: Option<String>,
    pub image_url: Option<String>,
    pub updated_at: Option<String>,
    #[serde(default)]
    pub ignored: Option<bool>,
    #[serde(default)]
    pub release_channel: Option<String>,
    #[serde(default)]
    pub interface_versions: Option<Vec<String>>,
    #[serde(default)]
    pub managed: bool,
    #[serde(default)]
    pub fingerprint: Option<String>,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub last_check_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddonVersion {
    pub version: String,
    pub game_version: String,
    pub download_url: String,
    pub release_date: Option<String>,
    pub changelog: Option<String>,
    pub stability: Option<String>, // "release", "beta", "alpha"
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddonDetails {
    pub id: String,
    pub name: String,
    pub author: String,
    pub summary: String,
    pub description: String,
    pub image_url: Option<String>,
    pub screenshots: Vec<String>,
    pub versions: Vec<AddonVersion>,
    pub download_url: Option<String>,
    pub website_url: Option<String>,
    #[serde(default)]
    pub source_url: Option<String>,
    pub source: String,
    pub downloads: Option<String>,
    pub latest_version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateCheckResult {
    pub addons: Vec<Addon>,
    pub checked: usize,
    pub updates_available: usize,
    pub failed_count: usize,
    pub skipped_unmanaged: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RematchSummary {
    pub addons: Vec<Addon>,
    pub total: usize,
    pub rematched: usize,
    pub thumbnails_backfilled: usize,
    pub still_unmatched: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WagoSearchResult {
    pub name: String,
    pub summary: String,
    pub slug: String,
    pub author: String,
    pub image_url: Option<String>,
    pub downloads: Option<String>,
    pub updated_at: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub download_count: Option<u64>,
    #[serde(default)]
    pub flavor_compatible: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScannedAddon {
    pub folder_name: String,
    pub folders: Vec<String>,
    pub title: String,
    pub version: String,
    pub author: String,
    pub notes: Option<String>,
    pub wago_id: Option<String>,
    pub curse_id: Option<String>,
    #[serde(default)]
    pub wowi_id: Option<String>,
    #[serde(default)]
    pub tukui_id: Option<String>,
    #[serde(default)]
    pub interface_versions: Vec<String>,
    #[serde(default)]
    pub fingerprint: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppUpdateInfo {
    pub current_version: String,
    pub latest_version: String,
    pub release_notes: Option<String>,
    pub download_url: Option<String>,
    pub html_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogueEntry {
    pub name: String,
    pub full_name: String,
    pub url: String,
    pub description: Option<String>,
    pub curse_id: Option<String>,
    pub wago_id: Option<String>,
    #[serde(default)]
    pub flavors: Vec<String>,
    #[serde(default)]
    pub wowi_id: Option<String>,
    #[serde(default)]
    pub has_release_json: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TukuiAddon {
    pub id: i64,
    pub slug: String,
    pub name: String,
    pub author: String,
    pub version: String,
    pub url: String,
    pub small_desc: Option<String>,
    pub desc: Option<String>,
    pub web_url: Option<String>,
    pub logo_url: Option<String>,
    pub screenshot_url: Option<String>,
    #[serde(default)]
    pub directories: Option<Vec<String>>,
    pub last_update: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitHubEtagEntry {
    pub etag: String,
    pub body: serde_json::Value,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GitHubRateLimit {
    pub remaining: Option<u32>,
    pub limit: Option<u32>,
    pub reset_at: Option<i64>,
    pub authenticated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WowiAddonEntry {
    pub path: Option<String>,
    pub add_on_version: Option<String>,
    pub api_version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WowiFileListItem {
    pub id: u64,
    #[serde(default)]
    pub category_id: Option<u64>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub version: String,
    #[serde(default)]
    pub last_update: Option<i64>,
    #[serde(default)]
    pub addon_status: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub title: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub author: String,
    #[serde(default)]
    pub file_info_uri: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub downloads: u64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub downloads_monthly: u64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub favorites: u64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub game_versions: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub addons: Vec<WowiAddonEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WowiImage {
    pub thumb_url: Option<String>,
    pub image_url: Option<String>,
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WowiFileDetails {
    pub id: u64,
    #[serde(default)]
    pub category_id: Option<u64>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub version: String,
    #[serde(default)]
    pub last_update: Option<i64>,
    #[serde(default)]
    pub file_name: Option<String>,
    #[serde(default)]
    pub download_uri: Option<String>,
    #[serde(default)]
    pub file_info_uri: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub title: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub author: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub change_log: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub downloads: u64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub favorites: u64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub images: Vec<WowiImage>,
}
