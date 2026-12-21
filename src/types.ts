export type GameFlavor = 'retail' | 'forever' | 'classic_era' | 'classic';

export interface FlavorInfo {
  id: GameFlavor;
  label: string;
  folder_name: string;
  version_hint: string;
  resolved_path?: string | null;
  addons_path?: string | null;
  detected: boolean;
  is_override: boolean;
}

export interface Settings {
  wow_path: string;
  wow_root_path?: string | null;
  flavor_paths?: Record<string, string>;
  github_token?: string | null;
  details_view_mode?: 'full' | 'drawer' | null;
  game_flavor?: GameFlavor | null;
  auto_update_addons?: boolean | null;
}

export interface Addon {
  id: string;
  name: string;
  author: string;
  source: 'github' | 'wago' | 'tukui' | 'wowi' | 'local' | string;
  repo?: string | null;
  wago_slug?: string | null;
  wowi_id?: string | null;
  installed_version?: string | null;
  latest_version?: string | null;
  has_update: boolean;
  folders: string[];
  download_url?: string | null;
  summary?: string | null;
  image_url?: string | null;
  updated_at?: string | null;
  ignored?: boolean | null;
  release_channel?: 'release' | 'beta' | 'alpha' | string | null;
  interface_versions?: string[] | null;
  managed?: boolean;
  fingerprint?: string | null;
  hidden?: boolean;
  last_check_error?: string | null;
}

export interface UpdateCheckResult {
  addons: Addon[];
  checked: number;
  updates_available: number;
  failed_count: number;
  skipped_unmanaged: number;
}

export interface RematchSummary {
  addons: Addon[];
  total: number;
  rematched: number;
  thumbnails_backfilled: number;
  still_unmatched: number;
}

export interface AddonPackItem {
  name: string;
  source: string;
  repo?: string | null;
  wago_slug?: string | null;
  tukui_slug?: string | null;
  wowi_id?: string | null;
}

export interface AddonPack {
  vault_version: string;
  name: string;
  game_flavor?: GameFlavor | string | null;
  export_date: string;
  addons: AddonPackItem[];
}

export interface AddonVersion {
  version: string;
  game_version: string;
  download_url: string;
  release_date?: string | null;
  changelog?: string | null;
  stability?: 'Release' | 'Beta' | 'Alpha' | string | null;
}

export interface AddonDetails {
  id: string;
  name: string;
  author: string;
  summary: string;
  description: string;
  image_url?: string | null;
  screenshots: string[];
  versions: AddonVersion[];
  download_url?: string | null;
  website_url?: string | null;
  source_url?: string | null;
  source: string;
  downloads?: string | null;
  latest_version?: string | null;
}

export interface WagoSearchResult {
  name: string;
  summary: string;
  slug: string;
  author: string;
  image_url?: string | null;
  downloads?: string | null;
  updated_at?: string | null;
  source?: 'wago' | 'github' | 'wowi' | 'tukui' | string | null;
  download_count?: number | null;
  flavor_compatible?: boolean | null;
}

export interface ScannedAddon {
  folder_name: string;
  folders: string[];
  title: string;
  version: string;
  author: string;
  notes?: string | null;
  wago_id?: string | null;
  curse_id?: string | null;
  wowi_id?: string | null;
  tukui_id?: string | null;
  interface_versions?: string[];
  fingerprint?: string | null;
}

export interface AppUpdateInfo {
  current_version: string;
  latest_version: string;
  release_notes?: string | null;
  download_url?: string | null;
  html_url: string;
}

export interface GitHubRateLimit {
  remaining?: number | null;
  limit?: number | null;
  reset_at?: number | null;
  authenticated: boolean;
}
