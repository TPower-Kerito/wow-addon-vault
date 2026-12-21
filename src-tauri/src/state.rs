use std::collections::HashMap;
use std::time::{Duration, Instant};
use reqwest::header::HeaderMap;
use tokio::sync::{Mutex, RwLock};

use crate::config;
use crate::models::{
    CatalogueEntry, GitHubEtagEntry, GitHubRateLimit, TukuiAddon, WowiFileListItem,
};
use crate::sources::CatalogueIndex;

pub const CATALOGUE_MEM_TTL: Duration = Duration::from_secs(60 * 60); // 1 hour
pub const TUKUI_MEM_TTL: Duration = Duration::from_secs(15 * 60); // 15 minutes
pub const WOWI_MEM_TTL: Duration = Duration::from_secs(60 * 60); // 1 hour

pub struct CachedCatalogue {
    pub entries: Vec<CatalogueEntry>,
    pub index: CatalogueIndex,
    pub fetched_at: Instant,
}

pub struct CachedTukui {
    pub addons: Vec<TukuiAddon>,
    pub fetched_at: Instant,
}

pub struct CachedWowi {
    pub items: Vec<WowiFileListItem>,
    pub fetched_at: Instant,
}

pub struct AppState {
    pub http: reqwest::Client,
    pub vault_lock: Mutex<()>,
    pub catalogue_cache: RwLock<Option<CachedCatalogue>>,
    pub tukui_cache: RwLock<Option<CachedTukui>>,
    pub wowi_cache: RwLock<Option<CachedWowi>>,
    pub wago_inertia_version: RwLock<Option<String>>,
    pub github_etag_cache: Mutex<HashMap<String, GitHubEtagEntry>>,
    pub github_rate_limit: RwLock<GitHubRateLimit>,
}

impl AppState {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .user_agent(concat!("WoWAddonVault/", env!("CARGO_PKG_VERSION")))
            .gzip(true)
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()
            .expect("Failed to initialize shared HTTP client");

        let etag_map = config::load_github_etag_cache();

        Self {
            http,
            vault_lock: Mutex::new(()),
            catalogue_cache: RwLock::new(None),
            tukui_cache: RwLock::new(None),
            wowi_cache: RwLock::new(None),
            wago_inertia_version: RwLock::new(None),
            github_etag_cache: Mutex::new(etag_map),
            github_rate_limit: RwLock::new(GitHubRateLimit::default()),
        }
    }

    pub async fn update_rate_limit(&self, headers: &HeaderMap, authenticated: bool) {
        let remaining = headers
            .get("x-ratelimit-remaining")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u32>().ok());
        let limit = headers
            .get("x-ratelimit-limit")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u32>().ok());
        let reset_at = headers
            .get("x-ratelimit-reset")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<i64>().ok());

        if remaining.is_some() || limit.is_some() || reset_at.is_some() {
            let mut rl = self.github_rate_limit.write().await;
            if let Some(r) = remaining {
                rl.remaining = Some(r);
            }
            if let Some(l) = limit {
                rl.limit = Some(l);
            }
            if let Some(ts) = reset_at {
                rl.reset_at = Some(ts);
            }
            rl.authenticated = authenticated;
        }
    }

    pub async fn get_rate_limit(&self) -> GitHubRateLimit {
        self.github_rate_limit.read().await.clone()
    }

    pub async fn get_etag_entry(&self, url: &str) -> Option<GitHubEtagEntry> {
        let guard = self.github_etag_cache.lock().await;
        guard.get(url).cloned()
    }

    pub async fn set_etag_entry(&self, url: String, entry: GitHubEtagEntry) {
        let mut guard = self.github_etag_cache.lock().await;
        guard.insert(url, entry);
        let _ = config::save_github_etag_cache(&guard);
    }

    pub async fn get_cached_catalogue(&self) -> Option<(Vec<CatalogueEntry>, CatalogueIndex)> {
        let guard = self.catalogue_cache.read().await;
        if let Some(cached) = guard.as_ref() {
            if cached.fetched_at.elapsed() < CATALOGUE_MEM_TTL {
                return Some((cached.entries.clone(), cached.index.clone()));
            }
        }
        None
    }

    pub async fn set_cached_catalogue(&self, entries: Vec<CatalogueEntry>, index: CatalogueIndex) {
        let mut guard = self.catalogue_cache.write().await;
        *guard = Some(CachedCatalogue {
            entries,
            index,
            fetched_at: Instant::now(),
        });
    }

    pub async fn get_cached_tukui(&self) -> Option<Vec<TukuiAddon>> {
        let guard = self.tukui_cache.read().await;
        if let Some(cached) = guard.as_ref() {
            if cached.fetched_at.elapsed() < TUKUI_MEM_TTL {
                return Some(cached.addons.clone());
            }
        }
        None
    }

    pub async fn set_cached_tukui(&self, addons: Vec<TukuiAddon>) {
        let mut guard = self.tukui_cache.write().await;
        *guard = Some(CachedTukui {
            addons,
            fetched_at: Instant::now(),
        });
    }

    pub async fn get_cached_wowi(&self) -> Option<Vec<WowiFileListItem>> {
        let guard = self.wowi_cache.read().await;
        if let Some(cached) = guard.as_ref() {
            if cached.fetched_at.elapsed() < WOWI_MEM_TTL {
                return Some(cached.items.clone());
            }
        }
        None
    }

    pub async fn set_cached_wowi(&self, items: Vec<WowiFileListItem>) {
        let mut guard = self.wowi_cache.write().await;
        *guard = Some(CachedWowi {
            items,
            fetched_at: Instant::now(),
        });
    }

    pub async fn get_wago_version(&self) -> Option<String> {
        self.wago_inertia_version.read().await.clone()
    }

    pub async fn set_wago_version(&self, version: String) {
        let mut guard = self.wago_inertia_version.write().await;
        *guard = Some(version);
    }

    pub async fn clear_wago_version(&self) {
        let mut guard = self.wago_inertia_version.write().await;
        *guard = None;
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}
