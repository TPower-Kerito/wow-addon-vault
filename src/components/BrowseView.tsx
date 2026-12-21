import React, { useState, useEffect, useRef, useMemo } from 'react';
import type { WagoSearchResult, Addon } from '../types';
import { invoke } from '@tauri-apps/api/core';
import {
  Search,
  Download,
  Loader2,
  CheckCircle2,
  Sparkles,
  ChevronDown,
  Layers,
  FolderOpen,
  Eye,
  X,
} from 'lucide-react';
import { GithubIcon } from './GithubIcon';

export interface BrowseState {
  search: string;
  category: string;
  sourceFilter: 'all' | 'wago' | 'github' | 'wowi' | 'tukui';
  sortBy: 'relevance' | 'popularity' | 'updated';
  page: number;
  items: WagoSearchResult[];
  hasMore: boolean;
  lastQueryKey: string;
}

export const INITIAL_BROWSE_STATE: BrowseState = {
  search: '',
  category: 'all',
  sourceFilter: 'all',
  sortBy: 'relevance',
  page: 1,
  items: [],
  hasMore: true,
  lastQueryKey: '',
};

interface Props {
  installedAddons: Addon[];
  browseState: BrowseState;
  onBrowseStateChange: React.Dispatch<React.SetStateAction<BrowseState>>;
  onSelectAddon: (slug: string) => void;
  onQuickInstall: (slug: string) => void;
  onAddGithub: (repo: string) => void;
  installingId: string | null;
  showToast: (msg: string, type?: 'info' | 'error') => void;
}

const CATEGORIES = [
  { id: 'all', label: 'All Categories' },
  { id: '19', label: 'Combat' },
  { id: '16', label: 'Unit Frames' },
  { id: '14', label: 'Boss Encounters' },
  { id: '9', label: 'Bags & Inventory' },
  { id: '18', label: 'Action Bars' },
  { id: '4', label: 'PvP' },
  { id: '1', label: 'Chat & Communication' },
];

const SOURCE_FILTERS = [
  { id: 'all', label: 'All Sources' },
  { id: 'wago', label: 'Wago' },
  { id: 'github', label: 'GitHub' },
  { id: 'wowi', label: 'WoWInterface' },
  { id: 'tukui', label: 'Tukui' },
] as const;

const SORT_OPTIONS = [
  { id: 'relevance', label: 'Relevance' },
  { id: 'popularity', label: 'Popularity' },
  { id: 'updated', label: 'Recently Updated' },
] as const;

const normalizeStrict = (s: string) => s.toLowerCase().replace(/[^a-z0-9]/g, '');

export const BrowseView: React.FC<Props> = ({
  installedAddons,
  browseState,
  onBrowseStateChange,
  onSelectAddon,
  onQuickInstall,
  onAddGithub,
  installingId,
  showToast,
}) => {
  const { search, category, sourceFilter, sortBy, page, items, hasMore, lastQueryKey } =
    browseState;

  const [debouncedSearch, setDebouncedSearch] = useState(search);
  const [loading, setLoading] = useState(false);
  const [searchFocused, setSearchFocused] = useState(false);

  // GitHub Accordion state
  const [showGithubBox, setShowGithubBox] = useState(false);
  const [githubInput, setGithubInput] = useState('');
  const [githubLoading, setGithubLoading] = useState(false);

  const loaderRef = useRef<HTMLDivElement>(null);
  const searchBoxRef = useRef<HTMLDivElement>(null);
  const requestIdRef = useRef(0);

  // Close autocomplete dropdown when clicking outside
  useEffect(() => {
    const handleOutside = (e: MouseEvent) => {
      if (searchBoxRef.current && !searchBoxRef.current.contains(e.target as Node)) {
        setSearchFocused(false);
      }
    };
    document.addEventListener('mousedown', handleOutside);
    return () => document.removeEventListener('mousedown', handleOutside);
  }, []);

  // Single debounced search (300ms) to avoid duplicate backend/API requests per keystroke
  useEffect(() => {
    const timer = setTimeout(() => {
      setDebouncedSearch(search);
    }, 300);
    return () => clearTimeout(timer);
  }, [search]);

  const currentQueryKey = `${debouncedSearch.trim().toLowerCase()}|${category}|${sourceFilter}|${sortBy}`;

  // Fetch only when the query key actually changes (preserves cached results on Back navigation)
  useEffect(() => {
    if (lastQueryKey === currentQueryKey && items.length > 0) {
      return;
    }
    onBrowseStateChange((prev) => ({
      ...prev,
      page: 1,
      items: [],
      hasMore: true,
    }));
    fetchCatalog(1, true, debouncedSearch, category, sourceFilter, sortBy, currentQueryKey);
  }, [currentQueryKey]);

  // Infinite Scroll Observer
  useEffect(() => {
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries[0].isIntersecting && !loading && hasMore) {
          loadNextPage();
        }
      },
      { threshold: 0.1 }
    );

    if (loaderRef.current) {
      observer.observe(loaderRef.current);
    }

    return () => observer.disconnect();
  }, [loading, hasMore, page, currentQueryKey]);

  const fetchCatalog = async (
    targetPage: number,
    reset: boolean,
    searchQuery: string,
    cat: string,
    src: string,
    sort: string,
    queryKey: string
  ) => {
    const currentReqId = ++requestIdRef.current;
    setLoading(true);
    try {
      const results = await invoke<WagoSearchResult[]>('browse_addons', {
        page: targetPage,
        query: searchQuery.trim() ? searchQuery.trim() : null,
        category: cat === 'all' ? null : cat,
        sourceFilter: src === 'all' ? null : src,
        sortBy: sort,
      });

      if (currentReqId !== requestIdRef.current) {
        return;
      }

      onBrowseStateChange((prev) => {
        if (results.length === 0) {
          return {
            ...prev,
            items: reset ? [] : prev.items,
            hasMore: false,
            lastQueryKey: queryKey,
          };
        }
        if (reset) {
          return {
            ...prev,
            items: results,
            page: targetPage,
            hasMore: true,
            lastQueryKey: queryKey,
          };
        }
        const existingSlugs = new Set(prev.items.map((i) => i.slug));
        const uniqueNext = results.filter((r) => !existingSlugs.has(r.slug));
        if (uniqueNext.length === 0) {
          return { ...prev, hasMore: false, lastQueryKey: queryKey };
        }
        return {
          ...prev,
          items: [...prev.items, ...uniqueNext],
          page: targetPage,
          lastQueryKey: queryKey,
        };
      });
    } catch (err) {
      if (currentReqId === requestIdRef.current) {
        console.error('Failed to browse addons:', err);
        onBrowseStateChange((prev) => ({ ...prev, hasMore: false }));
      }
    } finally {
      if (currentReqId === requestIdRef.current) {
        setLoading(false);
      }
    }
  };

  const loadNextPage = () => {
    if (loading || !hasMore) return;
    const nextPage = page + 1;
    onBrowseStateChange((prev) => ({ ...prev, page: nextPage }));
    fetchCatalog(
      nextPage,
      false,
      debouncedSearch,
      category,
      sourceFilter,
      sortBy,
      currentQueryKey
    );
  };

  const handleGithubSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!githubInput.trim()) return;
    setGithubLoading(true);
    try {
      await onAddGithub(githubInput.trim());
      setGithubInput('');
      setShowGithubBox(false);
    } finally {
      setGithubLoading(false);
    }
  };

  // Strict matching: prevents false positives like all Plater variants showing "Installed"
  const findInstalledAddon = (slug: string, name: string): Addon | undefined => {
    const slugLower = slug.toLowerCase();
    const expectedId =
      slugLower.startsWith('github:') ||
      slugLower.startsWith('tukui:') ||
      slugLower.startsWith('wowi:')
        ? slugLower
        : `wago:${slugLower}`;

    const isGithub = slugLower.startsWith('github:');
    const isWowi = slugLower.startsWith('wowi:');
    const isTukui = slugLower.startsWith('tukui:');
    const bareSlug = slugLower.replace(/^(wago:|github:|wowi:|tukui:)/, '');
    const normBareSlug = normalizeStrict(bareSlug);
    const normName = normalizeStrict(name);

    return installedAddons.find((a) => {
      // 1. Exact vault ID match
      if (a.id.toLowerCase() === expectedId) return true;

      // 2. Source-specific exact identifier match
      if (isGithub && a.repo && a.repo.toLowerCase() === bareSlug) return true;
      if (isWowi && a.wowi_id && a.wowi_id.trim() === bareSlug) return true;
      if (isTukui && a.source === 'tukui' && a.id.toLowerCase() === expectedId) return true;
      if (
        !isGithub &&
        !isWowi &&
        !isTukui &&
        a.wago_slug &&
        normalizeStrict(a.wago_slug) === normBareSlug
      ) {
        return true;
      }

      // 3. Exact normalized title match (no substring includes/startsWith)
      if (normName.length >= 2 && normalizeStrict(a.name) === normName) return true;

      // 4. Exact folder name match (no prefix/substring)
      if (
        a.folders &&
        a.folders.some((f) => {
          const nf = normalizeStrict(f);
          return nf.length >= 2 && (nf === normBareSlug || nf === normName);
        })
      ) {
        return true;
      }

      return false;
    });
  };

  // Lightweight autocomplete suggestions derived directly from the single debounced results
  const autocompleteSuggestions = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (q.length < 2 || items.length === 0) return [];
    return items.slice(0, 6);
  }, [search, items]);

  const handleOpenInstalledFolder = async (e: React.MouseEvent, addonId: string) => {
    e.stopPropagation();
    try {
      await invoke('open_addon_folder', { addonId });
    } catch (err: any) {
      showToast(`Could not open folder: ${err}`, 'error');
    }
  };

  return (
    <div className="space-y-6">
      {/* Top Header Card & Search Controls */}
      <div className="bg-[#161922] p-5 rounded-2xl border border-[#262c3d] space-y-4">
        {/* Search Input with Lightweight Autocomplete */}
        <div className="relative" ref={searchBoxRef}>
          <div className="relative flex items-center">
            <Search size={16} className="absolute left-3.5 text-slate-500" />
            <input
              type="text"
              value={search}
              onFocus={() => setSearchFocused(true)}
              onKeyDown={(e) => {
                if (e.key === 'Escape') setSearchFocused(false);
              }}
              onChange={(e) =>
                onBrowseStateChange((prev) => ({ ...prev, search: e.target.value }))
              }
              placeholder="Search Wago, WoWInterface, Tukui & GitHub addons (e.g. details, weakauras, plater)..."
              className="w-full bg-[#0d0f15] border border-[#262c3d] rounded-xl pl-10 pr-9 py-2.5 text-xs text-white placeholder-slate-500 focus:outline-none focus:border-amber-500 transition-colors"
            />
            {search && (
              <button
                onClick={() => {
                  onBrowseStateChange((prev) => ({ ...prev, search: '' }));
                  setSearchFocused(false);
                }}
                className="absolute right-3 text-slate-500 hover:text-white transition-colors"
                title="Clear search"
              >
                <X size={14} />
              </button>
            )}
          </div>

          {searchFocused && autocompleteSuggestions.length > 0 && (
            <div className="absolute left-0 right-0 top-full mt-1.5 z-30 bg-[#12151f] border border-[#2b3347] rounded-xl shadow-2xl overflow-hidden py-1 animate-in fade-in zoom-in-95 duration-100">
              <div className="px-3 py-1 text-[10px] font-bold uppercase tracking-wider text-slate-500 border-b border-[#22283a]">
                Quick Jump Results
              </div>
              {autocompleteSuggestions.map((s) => {
                const inst = findInstalledAddon(s.slug, s.name);
                return (
                  <button
                    key={s.slug}
                    onMouseDown={(e) => e.preventDefault()}
                    onClick={() => {
                      setSearchFocused(false);
                      onSelectAddon(s.slug);
                    }}
                    className="w-full px-3 py-2 flex items-center justify-between gap-3 hover:bg-[#1b2030] text-left transition-colors"
                  >
                    <div className="flex items-center gap-2.5 min-w-0">
                      {s.image_url ? (
                        <img
                          src={s.image_url}
                          alt={s.name}
                          className="w-6 h-6 rounded-md object-cover bg-[#0d0f15] shrink-0"
                        />
                      ) : (
                        <div className="w-6 h-6 rounded-md bg-cyan-500/10 border border-cyan-500/20 flex items-center justify-center text-cyan-400 shrink-0">
                          <Layers size={12} />
                        </div>
                      )}
                      <div className="min-w-0">
                        <div className="text-xs font-bold text-white truncate">{s.name}</div>
                        <div className="text-[10px] text-slate-500 truncate">
                          by {s.author} • {(s.source || 'wago').toUpperCase()}
                        </div>
                      </div>
                    </div>
                    {inst && (
                      <span className="text-[10px] font-semibold text-emerald-400 bg-emerald-500/10 border border-emerald-500/25 px-2 py-0.5 rounded-full shrink-0">
                        Installed
                      </span>
                    )}
                  </button>
                );
              })}
            </div>
          )}
        </div>

        {/* Source Filters & Sort Controls */}
        <div className="flex flex-col sm:flex-row sm:items-center justify-between gap-2.5">
          <div className="flex items-center gap-1.5 overflow-x-auto pb-1 sm:pb-0">
            {SOURCE_FILTERS.map((sf) => (
              <button
                key={sf.id}
                onClick={() =>
                  onBrowseStateChange((prev) => ({ ...prev, sourceFilter: sf.id }))
                }
                className={`px-2.5 py-1 rounded-lg text-[11px] font-semibold whitespace-nowrap transition-colors border ${
                  sourceFilter === sf.id
                    ? 'bg-cyan-500/20 text-cyan-300 border-cyan-500/40'
                    : 'bg-[#0d0f15] text-slate-400 hover:text-white border-[#262c3d]'
                }`}
              >
                {sf.label}
              </button>
            ))}
          </div>

          <div className="flex items-center gap-2 shrink-0">
            <span className="text-[11px] text-slate-500 font-semibold">Sort:</span>
            <select
              value={sortBy}
              onChange={(e) =>
                onBrowseStateChange((prev) => ({
                  ...prev,
                  sortBy: e.target.value as 'relevance' | 'popularity' | 'updated',
                }))
              }
              className="bg-[#0d0f15] border border-[#262c3d] rounded-lg px-2.5 py-1 text-[11px] text-slate-200 focus:outline-none focus:border-amber-500"
            >
              {SORT_OPTIONS.map((opt) => (
                <option key={opt.id} value={opt.id}>
                  {opt.label}
                </option>
              ))}
            </select>
          </div>
        </div>

        {/* Categories Chips */}
        <div className="flex items-center gap-2 overflow-x-auto pb-1">
          {CATEGORIES.map((cat) => (
            <button
              key={cat.id}
              onClick={() =>
                onBrowseStateChange((prev) => ({ ...prev, category: cat.id }))
              }
              className={`px-3 py-1.5 rounded-lg text-xs font-semibold whitespace-nowrap transition-colors ${
                category === cat.id
                  ? 'bg-amber-500 text-slate-950 font-bold'
                  : 'bg-[#0d0f15] text-slate-400 hover:text-white border border-[#262c3d]'
              }`}
            >
              {cat.label}
            </button>
          ))}
        </div>

        {/* GitHub Accordion Trigger */}
        <div className="pt-2 border-t border-[#262c3d]/60">
          <button
            onClick={() => setShowGithubBox(!showGithubBox)}
            className="flex items-center justify-between w-full text-xs font-bold text-purple-400 hover:text-purple-300 transition-colors py-1"
          >
            <div className="flex items-center gap-2">
              <GithubIcon size={16} />
              <span>Import Your Custom Addon or Open-Source project from GitHub</span>
            </div>
            <ChevronDown
              size={14}
              className={`transition-transform duration-200 ${showGithubBox ? 'rotate-180' : ''}`}
            />
          </button>

          {showGithubBox && (
            <form onSubmit={handleGithubSubmit} className="mt-3 flex gap-2">
              <input
                type="text"
                value={githubInput}
                onChange={(e) => setGithubInput(e.target.value)}
                placeholder="Enter GitHub repo: username/my-wow-addon or full URL..."
                className="flex-1 bg-[#0d0f15] border border-[#262c3d] rounded-xl px-4 py-2 text-xs text-white placeholder-slate-500 focus:outline-none focus:border-purple-500"
              />
              <button
                type="submit"
                disabled={githubLoading || !githubInput.trim()}
                className="bg-purple-600 hover:bg-purple-500 disabled:opacity-50 text-white font-bold px-4 py-2 rounded-xl text-xs flex items-center gap-1.5 shrink-0"
              >
                {githubLoading ? (
                  <Loader2 size={13} className="animate-spin" />
                ) : (
                  <Download size={13} />
                )}
                Import & Track
              </button>
            </form>
          )}
        </div>
      </div>

      {/* Catalog Cards Grid */}
      <div className="grid grid-cols-1 md:grid-cols-2 gap-3.5">
        {items.map((addon) => {
          const installedMatch = findInstalledAddon(addon.slug, addon.name);
          const installed = Boolean(installedMatch);
          const expectedId =
            addon.slug.startsWith('github:') ||
            addon.slug.startsWith('tukui:') ||
            addon.slug.startsWith('wowi:')
              ? addon.slug
              : `wago:${addon.slug}`;
          const isBusy = installingId === expectedId;

          const detectedSource =
            addon.source ||
            (addon.slug.startsWith('github:')
              ? 'github'
              : addon.slug.startsWith('tukui:')
              ? 'tukui'
              : addon.slug.startsWith('wowi:')
              ? 'wowi'
              : 'wago');

          const sourceBadge =
            detectedSource === 'github'
              ? { label: 'GitHub', cls: 'bg-purple-500/15 text-purple-300 border-purple-500/30' }
              : detectedSource === 'wowi'
              ? {
                  label: 'WoWInterface',
                  cls: 'bg-emerald-500/15 text-emerald-300 border-emerald-500/30',
                }
              : detectedSource === 'tukui'
              ? { label: 'Tukui', cls: 'bg-amber-500/15 text-amber-300 border-amber-500/30' }
              : { label: 'Wago', cls: 'bg-cyan-500/15 text-cyan-300 border-cyan-500/30' };

          const cardImageUrl =
            addon.image_url ||
            (detectedSource === 'github' && addon.slug.startsWith('github:')
              ? `https://github.com/${addon.slug.replace(/^github:/, '').split('/')[0]}.png?size=96`
              : null);

          return (
            <div
              key={addon.slug}
              onClick={() => onSelectAddon(addon.slug)}
              className="p-4 rounded-2xl bg-[#161922] border border-[#262c3d] hover:border-amber-500/40 hover:bg-[#1a1e29] transition-all cursor-pointer flex flex-col justify-between space-y-3 group"
            >
              <div className="flex items-start gap-3.5">
                {cardImageUrl ? (
                  <img
                    src={cardImageUrl}
                    alt={addon.name}
                    className="w-12 h-12 rounded-xl object-cover bg-[#0d0f15] border border-[#262c3d] shrink-0"
                  />
                ) : (
                  <div className="w-12 h-12 rounded-xl bg-cyan-500/10 border border-cyan-500/30 flex items-center justify-center text-cyan-400 font-bold text-lg shrink-0">
                    <Layers size={20} />
                  </div>
                )}

                <div className="min-w-0 flex-1 space-y-1">
                  <div className="flex items-center justify-between gap-2">
                    <h3 className="text-sm font-bold text-white group-hover:text-amber-400 transition-colors truncate">
                      {addon.name}
                    </h3>
                    <span
                      className={`text-[10px] font-bold px-2 py-0.5 rounded-full border shrink-0 ${sourceBadge.cls}`}
                    >
                      {sourceBadge.label}
                    </span>
                  </div>

                  <p className="text-xs text-slate-400 line-clamp-2">
                    {addon.summary || 'No summary available.'}
                  </p>

                  <div className="flex items-center gap-2 pt-1 text-[11px] text-slate-500">
                    <span>by {addon.author}</span>
                    {addon.downloads && (
                      <>
                        <span>•</span>
                        <span className="text-cyan-400 font-medium">📥 {addon.downloads}</span>
                      </>
                    )}
                  </div>
                </div>
              </div>

              {/* Card footer: Quick Actions for installed addons or Install button */}
              <div
                className="pt-2 border-t border-[#262c3d]/60 flex items-center justify-between gap-2"
                onClick={(e) => e.stopPropagation()}
              >
                <span className="text-[10px] text-slate-500 group-hover:text-amber-400/80 transition-colors flex items-center gap-1 truncate">
                  <Sparkles size={11} className="shrink-0" /> Click to view versions & details
                </span>

                <div className="flex items-center gap-1.5 shrink-0">
                  {installed && installedMatch && (
                    <>
                      <button
                        onClick={(e) => handleOpenInstalledFolder(e, installedMatch.id)}
                        className="p-1.5 rounded-lg bg-[#202534] hover:bg-[#2a3145] text-slate-300 hover:text-white border border-[#2e354a] transition-colors"
                        title="Open Addon Folder"
                      >
                        <FolderOpen size={13} />
                      </button>
                      <button
                        onClick={() => onSelectAddon(addon.slug)}
                        className="p-1.5 rounded-lg bg-[#202534] hover:bg-[#2a3145] text-slate-300 hover:text-white border border-[#2e354a] transition-colors"
                        title="View Addon Details"
                      >
                        <Eye size={13} />
                      </button>
                    </>
                  )}

                  <button
                    onClick={() => onQuickInstall(addon.slug)}
                    disabled={isBusy}
                    className={`px-3 py-1.5 rounded-lg text-xs font-bold transition-all flex items-center gap-1.5 ${
                      installed
                        ? 'bg-[#202534] text-emerald-400 border border-emerald-500/30 hover:bg-emerald-500/15'
                        : 'bg-amber-500 hover:bg-amber-400 text-slate-950 shadow-md shadow-amber-500/20'
                    }`}
                    title={installed ? 'Reinstall / Update this addon' : 'Install this addon'}
                  >
                    {isBusy ? (
                      <>
                        <Loader2 size={13} className="animate-spin" />
                        Installing...
                      </>
                    ) : installed ? (
                      <>
                        <CheckCircle2 size={13} />
                        Installed
                      </>
                    ) : (
                      <>
                        <Download size={13} />
                        Install
                      </>
                    )}
                  </button>
                </div>
              </div>
            </div>
          );
        })}
      </div>

      {/* Empty Search Result State */}
      {!loading && items.length === 0 && (
        <div className="p-10 text-center bg-[#161922] border border-[#262c3d] rounded-2xl text-xs text-slate-400">
          No addons found matching your current search and source filter.
        </div>
      )}

      {/* Infinite Scroll Loader & End Status */}
      <div ref={loaderRef} className="py-8 text-center text-xs text-slate-500">
        {loading && (
          <div className="flex items-center justify-center gap-2 text-amber-400 font-semibold">
            <Loader2 size={16} className="animate-spin" />
            Loading more addons...
          </div>
        )}
        {!hasMore && items.length > 0 && <span>You have reached the end of the catalog.</span>}
      </div>
    </div>
  );
};
