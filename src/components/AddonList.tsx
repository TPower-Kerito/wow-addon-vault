import React, { useState, useMemo } from 'react';
import type { Addon, GameFlavor } from '../types';
import {
  Search,
  CheckCircle2,
  ArrowUpCircle,
  Download,
  Loader2,
  Folder,
  Sparkles,
  LayoutList,
  List,
  LayoutGrid,
  Layers,
  MoreVertical,
  ArrowUpDown,
  ArrowUp,
  ArrowDown,
  CheckSquare,
  Square,
  ChevronDown,
  ChevronRight,
  Clock,
  AlertCircle,
  EyeOff,
  Eye,
  ShieldCheck,
  AlertTriangle,
  Link2,
} from 'lucide-react';
import { GithubIcon } from './GithubIcon';
import { AddonContextMenu } from './AddonContextMenu';
import { LinkSourceModal } from './LinkSourceModal';

type ViewMode = 'table' | 'list' | 'tiles' | 'grouped';
type SortField = 'name' | 'latest_version' | 'author' | 'status';
type SortOrder = 'asc' | 'desc';

interface Props {
  addons: Addon[];
  gameFlavor: GameFlavor;
  installingId: string | null;
  queuedIds: Set<string>;
  failedIds: Record<string, string>;
  onInstallOrUpdate: (id: string) => void;
  onBatchUpdate: (ids: string[]) => void;
  onDelete: (id: string) => void;
  onOpenAddModal: () => void;
  onSelectAddon?: (addonId: string) => void;
  onUpdateAddon?: (updated: Addon) => void;
  onAdoptAddon?: (addonId: string, managed: boolean) => void;
  onToggleHidden?: (addonId: string, hidden: boolean) => void;
  onUpdateAll?: () => void;
  updatingAll?: boolean;
  autoUpdateEnabled?: boolean;
  onToggleAutoUpdate?: () => void;
  onRequestConfirm: (opts: {
    title: string;
    message: string;
    confirmLabel?: string;
    danger?: boolean;
    onConfirm: () => void;
  }) => void;
  showToast?: (msg: string, type?: 'info' | 'error') => void;
}

export const AddonList: React.FC<Props> = ({
  addons,
  gameFlavor,
  installingId,
  queuedIds,
  failedIds,
  onInstallOrUpdate,
  onBatchUpdate,
  onDelete,
  onOpenAddModal,
  onSelectAddon,
  onUpdateAddon,
  onAdoptAddon,
  onToggleHidden,
  onUpdateAll,
  updatingAll = false,
  autoUpdateEnabled = false,
  onToggleAutoUpdate,
  onRequestConfirm,
  showToast = () => {},
}) => {
  const [search, setSearch] = useState('');
  const [filter, setFilter] = useState<
    'all' | 'updates' | 'github' | 'wago' | 'wowi' | 'tukui' | 'ignored' | 'external' | 'hidden'
  >('all');

  // View Mode with localStorage persistence
  const [viewMode, setViewMode] = useState<ViewMode>(() => {
    return (localStorage.getItem('addon_vault_view_mode') as ViewMode) || 'table';
  });

  const handleSetViewMode = (mode: ViewMode) => {
    setViewMode(mode);
    localStorage.setItem('addon_vault_view_mode', mode);
  };

  // Sorting for Table view
  const [sortField, setSortField] = useState<SortField>('name');
  const [sortOrder, setSortOrder] = useState<SortOrder>('asc');

  const toggleSort = (field: SortField) => {
    if (sortField === field) {
      setSortOrder((prev) => (prev === 'asc' ? 'desc' : 'asc'));
    } else {
      setSortField(field);
      setSortOrder('asc');
    }
  };

  // Multi-selection
  const [selectedIds, setSelectedIds] = useState<Set<string>>(new Set());

  // Right-click context menu
  const [contextMenu, setContextMenu] = useState<{
    x: number;
    y: number;
    addon: Addon;
  } | null>(null);

  // Link Remote Source Modal
  const [addonToLink, setAddonToLink] = useState<Addon | null>(null);

  // Collapsed groups in grouped view
  const [collapsedGroups, setCollapsedGroups] = useState<Record<string, boolean>>({});

  const toggleGroup = (groupKey: string) => {
    setCollapsedGroups((prev) => ({
      ...prev,
      [groupKey]: !prev[groupKey],
    }));
  };

  const isExternalAddon = (addon: Addon) => addon.managed === false || addon.source === 'local';

  const isAddonUpdatable = (addon: Addon) => {
    if (addon.ignored || addon.hidden || isExternalAddon(addon)) return false;
    if (!addon.latest_version || addon.latest_version === '-' || addon.latest_version === 'none') return false;
    return Boolean(addon.has_update);
  };

  const managedVisible = useMemo(
    () => addons.filter((a) => !a.hidden && !isExternalAddon(a)),
    [addons]
  );
  const externalVisible = useMemo(
    () => addons.filter((a) => !a.hidden && isExternalAddon(a)),
    [addons]
  );
  const hiddenAddons = useMemo(() => addons.filter((a) => Boolean(a.hidden)), [addons]);

  // Filter & Search
  const filtered = useMemo(() => {
    const baseList =
      filter === 'external'
        ? externalVisible
        : filter === 'hidden'
        ? hiddenAddons
        : managedVisible;

    return baseList.filter((addon) => {
      const matchSearch =
        addon.name.toLowerCase().includes(search.toLowerCase()) ||
        addon.author.toLowerCase().includes(search.toLowerCase()) ||
        (addon.summary && addon.summary.toLowerCase().includes(search.toLowerCase()));

      if (!matchSearch) return false;

      if (filter === 'updates') return isAddonUpdatable(addon);
      if (filter === 'github') return addon.source === 'github';
      if (filter === 'wago') return addon.source === 'wago';
      if (filter === 'wowi') return addon.source === 'wowi';
      if (filter === 'tukui') return addon.source === 'tukui';
      if (filter === 'ignored') return Boolean(addon.ignored);

      return true;
    });
  }, [managedVisible, externalVisible, hiddenAddons, search, filter]);

  // Sort filtered list: CurseForge style (Updatable addons ALWAYS at the very top)
  const sorted = useMemo(() => {
    return [...filtered].sort((a, b) => {
      const aUpdatable = isAddonUpdatable(a);
      const bUpdatable = isAddonUpdatable(b);

      // Prioritize addons requiring updates to top
      if (aUpdatable !== bUpdatable) {
        return aUpdatable ? -1 : 1;
      }

      let comparison = 0;
      if (sortField === 'name') {
        comparison = a.name.localeCompare(b.name, undefined, { sensitivity: 'base' });
      } else if (sortField === 'author') {
        comparison = a.author.localeCompare(b.author, undefined, { sensitivity: 'base' });
      } else if (sortField === 'latest_version') {
        comparison = (a.latest_version || '').localeCompare(b.latest_version || '');
      } else if (sortField === 'status') {
        const aScore = aUpdatable ? 2 : a.installed_version ? 1 : 0;
        const bScore = bUpdatable ? 2 : b.installed_version ? 1 : 0;
        comparison = aScore - bScore;
      }
      return sortOrder === 'asc' ? comparison : -comparison;
    });
  }, [filtered, sortField, sortOrder]);

  const updateCount = managedVisible.filter(isAddonUpdatable).length;
  const githubCount = managedVisible.filter((a) => a.source === 'github').length;
  const wagoCount = managedVisible.filter((a) => a.source === 'wago').length;
  const wowiCount = managedVisible.filter((a) => a.source === 'wowi').length;
  const tukuiCount = managedVisible.filter((a) => a.source === 'tukui').length;
  const ignoredCount = managedVisible.filter((a) => a.ignored).length;
  const externalCount = externalVisible.length;
  const hiddenCount = hiddenAddons.length;

  const renderSourceBadge = (source: string) => {
    switch (source) {
      case 'github':
        return (
          <span className="text-[10px] font-semibold px-2 py-0.5 rounded-full bg-purple-500/10 text-purple-400 border border-purple-500/20">
            GitHub
          </span>
        );
      case 'wowi':
        return (
          <span className="text-[10px] font-semibold px-2 py-0.5 rounded-full bg-emerald-500/10 text-emerald-400 border border-emerald-500/20">
            WoWInterface
          </span>
        );
      case 'tukui':
        return (
          <span className="text-[10px] font-semibold px-2 py-0.5 rounded-full bg-amber-500/10 text-amber-400 border border-amber-500/20">
            Tukui
          </span>
        );
      case 'wago':
        return (
          <span className="text-[10px] font-semibold px-2 py-0.5 rounded-full bg-cyan-500/10 text-cyan-400 border border-cyan-500/20">
            Wago
          </span>
        );
      default:
        return (
          <span className="text-[10px] font-semibold px-2 py-0.5 rounded-full bg-slate-700/60 text-slate-300 border border-slate-600/60">
            Local
          </span>
        );
    }
  };

  // Selection handlers
  const handleSelectAll = () => {
    if (selectedIds.size === sorted.length) {
      setSelectedIds(new Set());
    } else {
      setSelectedIds(new Set(sorted.map((a) => a.id)));
    }
  };

  const handleToggleSelect = (id: string, e?: React.MouseEvent) => {
    if (e) e.stopPropagation();
    setSelectedIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) {
        next.delete(id);
      } else {
        next.add(id);
      }
      return next;
    });
  };

  const handleContextMenu = (e: React.MouseEvent, addon: Addon) => {
    e.preventDefault();
    e.stopPropagation();
    setContextMenu({
      x: e.clientX,
      y: e.clientY,
      addon,
    });
  };

  // Format numeric WoW TOC interface (e.g. 120100 -> "12.1.0", 16001 -> "1.60.1")
  const formatTocPatch = (raw: string): string => {
    const n = parseInt(raw, 10);
    if (Number.isNaN(n) || n < 10000) return raw;
    const major = Math.floor(n / 10000);
    const minor = Math.floor((n % 10000) / 100);
    const patch = n % 100;
    return `${major}.${minor}.${patch}`;
  };

  // Helper for rendering `.toc` Interface Compatibility Badge
  const renderInterfaceBadge = (addon: Addon) => {
    const ifaces = addon.interface_versions;
    if (!ifaces || ifaces.length === 0) return null;

    const isCompatible = ifaces.some((iv) => {
      const n = parseInt(iv, 10);
      if (Number.isNaN(n)) return false;
      if (gameFlavor === 'retail') return n >= 100000 && n < 140000;
      if (gameFlavor === 'forever') return n >= 16000 && n < 17000;
      if (gameFlavor === 'classic_era') return n >= 11300 && n < 12000;
      if (gameFlavor === 'classic') return n >= 20000 && n < 60000;
      return false;
    });

    const primary = ifaces[ifaces.length - 1];
    const readable = formatTocPatch(primary);
    return (
      <span
        className={`text-[9px] font-mono px-1.5 py-0.5 rounded border shrink-0 ${
          isCompatible
            ? 'bg-emerald-500/10 text-emerald-400 border-emerald-500/25'
            : 'bg-amber-500/10 text-amber-400 border-amber-500/25'
        }`}
        title={`Patch ${readable} (TOC ${ifaces.join(', ')}) — ${
          isCompatible ? 'Compatible with active flavor' : 'Check flavor compatibility'
        }`}
      >
        {readable}
      </span>
    );
  };

  const renderCheckErrorBadge = (addon: Addon) => {
    if (!addon.last_check_error) return null;
    return (
      <span
        className="text-[9px] font-semibold px-1.5 py-0.5 rounded border bg-rose-500/15 text-rose-300 border-rose-500/35 flex items-center gap-1 shrink-0"
        title={`Update check failed: ${addon.last_check_error}`}
      >
        <AlertTriangle size={10} />
        Check Error
      </span>
    );
  };

  // Helper for rendering Addon Icon / Avatar
  const renderAvatar = (addon: Addon, sizeClass = 'w-9 h-9 text-xs') => {
    if (addon.image_url) {
      return (
        <img
          src={addon.image_url}
          alt={addon.name}
          className={`${sizeClass} rounded-xl object-cover bg-[#0d0f15] border border-[#262c3d] shrink-0 shadow-md`}
        />
      );
    }
    return (
      <div
        className={`${sizeClass} rounded-xl flex items-center justify-center shrink-0 border font-black shadow-md ${
          addon.source === 'github'
            ? 'bg-purple-500/10 border-purple-500/30 text-purple-400'
            : 'bg-gradient-to-br from-amber-500/10 to-purple-600/10 border-[#262c3d] text-amber-400'
        }`}
      >
        {addon.source === 'github' ? (
          <GithubIcon size={16} />
        ) : (
          addon.name.replace(/[^a-zA-Z0-9]/g, '').charAt(0).toUpperCase() || 'W'
        )}
      </div>
    );
  };

  // Helper for rendering Action Button (with Queued / Updating / Error states)
  const renderActionButton = (addon: Addon, compact = false) => {
    const isBusy = installingId === addon.id;
    const isQueued = queuedIds.has(addon.id);
    const failedMsg = failedIds[addon.id];
    const hasUpdate = isAddonUpdatable(addon);

    if (isQueued && !isBusy) {
      return (
        <span
          className={`bg-amber-500/15 text-amber-300 border border-amber-500/30 rounded-xl font-semibold flex items-center justify-center gap-1.5 select-none ${
            compact ? 'px-2.5 py-1 text-[11px]' : 'px-3 py-1.5 text-xs'
          }`}
        >
          <Clock size={12} />
          <span>Queued</span>
        </span>
      );
    }

    if (isBusy) {
      return (
        <span
          className={`bg-emerald-500/20 text-emerald-300 border border-emerald-500/40 rounded-xl font-bold flex items-center justify-center gap-1.5 select-none ${
            compact ? 'px-3 py-1 text-xs' : 'px-4 py-2 text-xs'
          }`}
        >
          <Loader2 size={13} className="animate-spin" />
          <span>Updating...</span>
        </span>
      );
    }

    if (failedMsg) {
      return (
        <button
          onClick={(e) => {
            e.stopPropagation();
            onInstallOrUpdate(addon.id);
          }}
          title={failedMsg}
          className={`bg-rose-500/15 hover:bg-rose-500/25 text-rose-300 border border-rose-500/40 rounded-xl font-semibold flex items-center justify-center gap-1.5 transition-colors ${
            compact ? 'px-2.5 py-1 text-[11px]' : 'px-3 py-1.5 text-xs'
          }`}
        >
          <AlertCircle size={12} />
          <span>Retry</span>
        </button>
      );
    }

    if (hasUpdate) {
      return (
        <button
          onClick={(e) => {
            e.stopPropagation();
            onInstallOrUpdate(addon.id);
          }}
          disabled={isBusy}
          className={`bg-emerald-500 hover:bg-emerald-400 text-slate-950 font-bold rounded-xl transition-all shadow-md shadow-emerald-500/20 flex items-center justify-center gap-1.5 disabled:opacity-50 ${
            compact ? 'px-3 py-1 text-xs' : 'px-4 py-2 text-xs'
          }`}
        >
          {addon.installed_version ? (
            <>
              <ArrowUpCircle size={13} />
              <span>Update</span>
            </>
          ) : (
            <>
              <Download size={13} />
              <span>Install</span>
            </>
          )}
        </button>
      );
    }

    if (addon.ignored) {
      return (
        <span
          className={`bg-slate-800/80 text-slate-400 border border-slate-700 rounded-xl font-medium flex items-center justify-center gap-1 select-none ${
            compact ? 'px-2.5 py-1 text-[11px]' : 'px-3 py-1.5 text-xs'
          }`}
        >
          Ignored
        </span>
      );
    }

    if (addon.hidden) {
      return (
        <button
          onClick={(e) => {
            e.stopPropagation();
            onToggleHidden && onToggleHidden(addon.id, false);
          }}
          className={`bg-[#1d222f] hover:bg-amber-500/15 hover:text-amber-300 text-slate-300 rounded-xl font-medium border border-[#2b3347] transition-colors flex items-center justify-center gap-1.5 ${
            compact ? 'px-2.5 py-1 text-[11px]' : 'px-3 py-1.5 text-xs'
          }`}
          title="Restore this addon to your list"
        >
          <Eye size={12} />
          <span>Unhide</span>
        </button>
      );
    }

    if (isExternalAddon(addon)) {
      return (
        <div className="flex items-center gap-1.5">
          {addon.source !== 'local' && onAdoptAddon ? (
            <button
              onClick={(e) => {
                e.stopPropagation();
                onAdoptAddon(addon.id, true);
              }}
              className={`bg-emerald-500/15 hover:bg-emerald-500/25 text-emerald-300 rounded-xl font-semibold border border-emerald-500/35 transition-colors flex items-center justify-center gap-1 ${
                compact ? 'px-2.5 py-1 text-[11px]' : 'px-3 py-1.5 text-xs'
              }`}
              title="Adopt into Managed addons"
            >
              <ShieldCheck size={12} />
              <span>Adopt</span>
            </button>
          ) : (
            <button
              onClick={(e) => {
                e.stopPropagation();
                setAddonToLink(addon);
              }}
              className={`bg-[#1d222f] hover:bg-cyan-500/15 hover:text-cyan-300 text-cyan-200 rounded-xl font-medium border border-cyan-500/30 transition-colors flex items-center justify-center gap-1 ${
                compact ? 'px-2.5 py-1 text-[11px]' : 'px-3 py-1.5 text-xs'
              }`}
              title="Link & Adopt this external addon to GitHub, Wago, WoWInterface, or Tukui"
            >
              <Link2 size={12} />
              <span>Adopt / Link</span>
            </button>
          )}
          {onToggleHidden && (
            <button
              onClick={(e) => {
                e.stopPropagation();
                onToggleHidden(addon.id, true);
              }}
              className="p-1.5 rounded-xl bg-[#1d222f] hover:bg-slate-700 text-slate-400 hover:text-white border border-[#2b3347] transition-colors"
              title="Hide this external folder"
            >
              <EyeOff size={12} />
            </button>
          )}
        </div>
      );
    }

    if (addon.last_check_error) {
      return (
        <button
          onClick={(e) => {
            e.stopPropagation();
            setAddonToLink(addon);
          }}
          title={`Update check failed: ${addon.last_check_error} — Click to repair/link source`}
          className={`bg-rose-500/15 hover:bg-cyan-500/20 text-rose-300 hover:text-cyan-200 border border-rose-500/40 hover:border-cyan-500/40 rounded-xl font-semibold flex items-center justify-center gap-1.5 transition-colors ${
            compact ? 'px-2.5 py-1 text-[11px]' : 'px-3 py-1.5 text-xs'
          }`}
        >
          <Link2 size={12} />
          <span>Link Source</span>
        </button>
      );
    }

    return (
      <button
        onClick={(e) => {
          e.stopPropagation();
          onInstallOrUpdate(addon.id);
        }}
        disabled={isBusy}
        className={`bg-[#1d222f] hover:bg-[#252c3d] text-slate-300 rounded-xl font-medium border border-[#2b3347] transition-colors flex items-center justify-center gap-1.5 ${
          compact ? 'px-2.5 py-1 text-[11px]' : 'px-3 py-1.5 text-xs'
        }`}
        title="Reinstall or check files"
      >
        <CheckCircle2 size={12} className="text-emerald-400" />
        <span>Up to date</span>
      </button>
    );
  };

  return (
    <div className="space-y-4">
      {/* Search, Filter & View Modes Toolbar */}
      <div className="flex flex-col gap-3 bg-[#161922] p-3 rounded-2xl border border-[#262c3d] shadow-lg">
        {/* Row 1: Search Input + Auto-Update Toggle + View Modes */}
        <div className="flex flex-col sm:flex-row items-stretch sm:items-center justify-between gap-3">
          {/* Left: Search Input */}
          <div className="relative flex-1 min-w-[200px]">
            <Search size={14} className="absolute left-3.5 top-1/2 -translate-y-1/2 text-slate-500" />
            <input
              type="text"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              placeholder="Search installed addons..."
              className="w-full bg-[#0d0f15] border border-[#262c3d] rounded-xl pl-9 pr-4 py-2 text-xs text-white placeholder-slate-500 focus:outline-none focus:border-amber-500 transition-colors"
            />
          </div>

          {/* Right: Auto-Update Quick Toggle & View Mode Toggle Buttons */}
          <div className="flex items-center gap-2 shrink-0 self-end sm:self-center">
            {onToggleAutoUpdate && (
              <button
                onClick={onToggleAutoUpdate}
                className={`px-3 py-1.5 rounded-xl text-xs font-semibold flex items-center gap-1.5 border transition-all ${
                  autoUpdateEnabled
                    ? 'bg-amber-500/15 text-amber-300 border-amber-500/40 shadow-sm shadow-amber-500/10'
                    : 'bg-[#0d0f15] text-slate-400 border-[#262c3d] hover:text-white'
                }`}
                title="Toggle automatic updates for managed addons"
              >
                <span
                  className={`w-2 h-2 rounded-full ${
                    autoUpdateEnabled ? 'bg-amber-400 animate-ping' : 'bg-slate-600'
                  }`}
                />
                <span>Auto-Update: {autoUpdateEnabled ? 'ON' : 'OFF'}</span>
              </button>
            )}

            <div className="flex items-center gap-1 bg-[#0d0f15] p-1 rounded-xl border border-[#262c3d]">
              <button
                onClick={() => handleSetViewMode('table')}
                title="Table View (Columns)"
                className={`p-1.5 rounded-lg transition-colors ${
                  viewMode === 'table'
                    ? 'bg-amber-500/20 text-amber-400 shadow-sm'
                    : 'text-slate-400 hover:text-slate-200 hover:bg-[#161922]'
                }`}
              >
                <LayoutList size={16} />
              </button>

              <button
                onClick={() => handleSetViewMode('list')}
                title="List View (Detailed Cards)"
                className={`p-1.5 rounded-lg transition-colors ${
                  viewMode === 'list'
                    ? 'bg-amber-500/20 text-amber-400 shadow-sm'
                    : 'text-slate-400 hover:text-slate-200 hover:bg-[#161922]'
                }`}
              >
                <List size={16} />
              </button>

              <button
                onClick={() => handleSetViewMode('tiles')}
                title="Tiles View (Grid)"
                className={`p-1.5 rounded-lg transition-colors ${
                  viewMode === 'tiles'
                    ? 'bg-amber-500/20 text-amber-400 shadow-sm'
                    : 'text-slate-400 hover:text-slate-200 hover:bg-[#161922]'
                }`}
              >
                <LayoutGrid size={16} />
              </button>

              <button
                onClick={() => handleSetViewMode('grouped')}
                title="Grouped View (By Status)"
                className={`p-1.5 rounded-lg transition-colors ${
                  viewMode === 'grouped'
                    ? 'bg-amber-500/20 text-amber-400 shadow-sm'
                    : 'text-slate-400 hover:text-slate-200 hover:bg-[#161922]'
                }`}
              >
                <Layers size={16} />
              </button>
            </div>
          </div>
        </div>

        {/* Row 2: Filter Pills (wrapped cleanly so External & Hidden are never clipped) */}
        <div className="flex flex-wrap items-center gap-1.5 pt-2 border-t border-[#242b3d]/70">
          <button
            onClick={() => setFilter('all')}
            className={`px-3 py-1.5 rounded-lg text-xs font-semibold whitespace-nowrap transition-colors ${
              filter === 'all'
                ? 'bg-amber-500/15 text-amber-400 border border-amber-500/30'
                : 'text-slate-400 hover:text-slate-200'
            }`}
          >
            Managed ({managedVisible.length})
          </button>

          <button
            onClick={() => setFilter('updates')}
            className={`px-3 py-1.5 rounded-lg text-xs font-semibold whitespace-nowrap transition-colors flex items-center gap-1.5 ${
              filter === 'updates'
                ? 'bg-emerald-500/15 text-emerald-400 border border-emerald-500/30'
                : 'text-slate-400 hover:text-slate-200'
            }`}
          >
            Updates ({updateCount})
          </button>

          <button
            onClick={() => setFilter('github')}
            className={`px-3 py-1.5 rounded-lg text-xs font-semibold whitespace-nowrap transition-colors flex items-center gap-1.5 ${
              filter === 'github'
                ? 'bg-purple-500/15 text-purple-400 border border-purple-500/30'
                : 'text-slate-400 hover:text-slate-200'
            }`}
          >
            GitHub ({githubCount})
          </button>

          <button
            onClick={() => setFilter('wago')}
            className={`px-3 py-1.5 rounded-lg text-xs font-semibold whitespace-nowrap transition-colors flex items-center gap-1.5 ${
              filter === 'wago'
                ? 'bg-cyan-500/15 text-cyan-400 border border-cyan-500/30'
                : 'text-slate-400 hover:text-slate-200'
            }`}
          >
            Wago ({wagoCount})
          </button>

          {wowiCount > 0 && (
            <button
              onClick={() => setFilter('wowi')}
              className={`px-3 py-1.5 rounded-lg text-xs font-semibold whitespace-nowrap transition-colors flex items-center gap-1.5 ${
                filter === 'wowi'
                  ? 'bg-emerald-500/15 text-emerald-400 border border-emerald-500/30'
                  : 'text-slate-400 hover:text-slate-200'
              }`}
            >
              WoWI ({wowiCount})
            </button>
          )}

          {tukuiCount > 0 && (
            <button
              onClick={() => setFilter('tukui')}
              className={`px-3 py-1.5 rounded-lg text-xs font-semibold whitespace-nowrap transition-colors flex items-center gap-1.5 ${
                filter === 'tukui'
                  ? 'bg-amber-500/15 text-amber-400 border border-amber-500/30'
                  : 'text-slate-400 hover:text-slate-200'
              }`}
            >
              Tukui ({tukuiCount})
            </button>
          )}

          {ignoredCount > 0 && (
            <button
              onClick={() => setFilter('ignored')}
              className={`px-3 py-1.5 rounded-lg text-xs font-semibold whitespace-nowrap transition-colors flex items-center gap-1.5 ${
                filter === 'ignored'
                  ? 'bg-slate-700 text-slate-200 border border-slate-600'
                  : 'text-slate-500 hover:text-slate-300'
              }`}
            >
              Ignored ({ignoredCount})
            </button>
          )}

          {externalCount > 0 && (
            <button
              onClick={() => setFilter('external')}
              className={`px-3 py-1.5 rounded-lg text-xs font-semibold whitespace-nowrap transition-colors flex items-center gap-1.5 ${
                filter === 'external'
                  ? 'bg-amber-500/15 text-amber-300 border border-amber-500/35'
                  : 'text-slate-400 hover:text-slate-200'
              }`}
              title="External / Unmanaged folders not auto-updated"
            >
              External ({externalCount})
            </button>
          )}

          {hiddenCount > 0 && (
            <button
              onClick={() => setFilter('hidden')}
              className={`px-3 py-1.5 rounded-lg text-xs font-semibold whitespace-nowrap transition-colors flex items-center gap-1.5 ${
                filter === 'hidden'
                  ? 'bg-slate-700 text-slate-200 border border-slate-600'
                  : 'text-slate-500 hover:text-slate-300'
              }`}
              title="Hidden addons"
            >
              Hidden ({hiddenCount})
            </button>
          )}
        </div>
      </div>

      {/* CurseForge Style Update Available Banner */}
      {updateCount > 0 && onUpdateAll && (
        <div className="bg-gradient-to-r from-emerald-500/15 via-emerald-500/10 to-transparent border border-emerald-500/30 p-3.5 rounded-2xl flex flex-col sm:flex-row items-start sm:items-center justify-between gap-3 shadow-lg shadow-emerald-500/5 animate-in fade-in duration-200">
          <div className="flex items-center gap-3">
            <div className="w-8 h-8 rounded-xl bg-emerald-500/20 text-emerald-400 flex items-center justify-center shrink-0">
              <ArrowUpCircle size={18} className="animate-pulse" />
            </div>
            <div>
              <h4 className="text-xs font-bold text-white flex items-center gap-2">
                Updates Available ({updateCount})
                <span className="text-[10px] font-normal text-emerald-400/90">
                  Ready to install
                </span>
              </h4>
              <p className="text-[11px] text-slate-400">
                Addons requiring updates are placed at the top of your list.
              </p>
            </div>
          </div>

          <div className="flex items-center gap-2 self-end sm:self-center">
            <button
              onClick={onUpdateAll}
              disabled={updatingAll}
              className="bg-emerald-500 hover:bg-emerald-400 text-slate-950 font-bold px-4 py-2 rounded-xl text-xs transition-all flex items-center gap-1.5 shadow-md shadow-emerald-500/20 disabled:opacity-50"
            >
              {updatingAll ? (
                <>
                  <Loader2 size={13} className="animate-spin" />
                  <span>Updating All...</span>
                </>
              ) : (
                <>
                  <ArrowUpCircle size={14} />
                  <span>Update All ({updateCount})</span>
                </>
              )}
            </button>
          </div>
        </div>
      )}

      {/* Batch Selection Action Bar */}
      {selectedIds.size > 0 && (
        <div className="bg-[#1b202d] border border-amber-500/30 px-4 py-2.5 rounded-xl flex items-center justify-between gap-4 text-xs animate-in fade-in duration-150">
          <div className="flex items-center gap-2 text-slate-200">
            <span className="font-bold text-amber-400">{selectedIds.size}</span>
            <span>addon(s) selected</span>
          </div>

          <div className="flex items-center gap-2">
            <button
              onClick={() => {
                const ids = Array.from(selectedIds);
                setSelectedIds(new Set());
                onBatchUpdate(ids);
              }}
              disabled={updatingAll}
              className="bg-emerald-500 hover:bg-emerald-400 disabled:opacity-50 text-slate-950 font-bold px-3 py-1 rounded-lg transition-colors flex items-center gap-1.5"
            >
              <ArrowUpCircle size={13} />
              Update Selected
            </button>
            <button
              onClick={() => setSelectedIds(new Set())}
              className="text-slate-400 hover:text-slate-200 px-2 py-1 transition-colors"
            >
              Deselect All
            </button>
          </div>
        </div>
      )}

      {/* Empty State */}
      {addons.length === 0 ? (
        <div className="text-center py-16 px-4 bg-[#161922] border border-[#262c3d] rounded-2xl space-y-4">
          <div className="w-16 h-16 rounded-2xl bg-amber-500/10 border border-amber-500/20 text-amber-400 flex items-center justify-center mx-auto text-2xl">
            📦
          </div>
          <div className="space-y-1">
            <h3 className="text-base font-bold text-white">Your Vault is Empty</h3>
            <p className="text-xs text-slate-400 max-w-md mx-auto">
              Scan existing addons on your PC or browse thousands of addons on Wago with zero CurseForge tracking.
            </p>
          </div>
          <button
            onClick={onOpenAddModal}
            className="bg-amber-500 hover:bg-amber-400 text-slate-950 font-bold px-5 py-2.5 rounded-xl text-xs transition-all shadow-lg shadow-amber-500/20 inline-flex items-center gap-2"
          >
            <Sparkles size={15} />
            Browse Addons
          </button>
        </div>
      ) : sorted.length === 0 ? (
        <div className="text-center py-12 bg-[#161922] border border-[#262c3d] rounded-2xl text-slate-400 text-xs">
          No addons match the current filter or search criteria.
        </div>
      ) : (
        /* Render View Mode */
        <>
          {/* ================= TABLE VIEW (CurseForge style) ================= */}
          {viewMode === 'table' && (
            <div className="bg-[#161922] border border-[#262c3d] rounded-2xl overflow-hidden shadow-xl">
              <div className="overflow-x-auto">
                <table className="w-full text-left text-xs border-collapse">
                  <thead>
                    <tr className="border-b border-[#242b3d] bg-[#11131a] text-slate-400 font-semibold select-none">
                      <th className="py-3 px-3.5 w-10 text-center">
                        <button
                          onClick={handleSelectAll}
                          className="text-slate-400 hover:text-white transition-colors"
                        >
                          {selectedIds.size === sorted.length && sorted.length > 0 ? (
                            <CheckSquare size={16} className="text-amber-400" />
                          ) : (
                            <Square size={16} />
                          )}
                        </button>
                      </th>
                      <th
                        onClick={() => toggleSort('name')}
                        className="py-3 px-3 cursor-pointer hover:text-white transition-colors"
                      >
                        <div className="flex items-center gap-1.5">
                          <span>Name</span>
                          {sortField === 'name' ? (
                            sortOrder === 'asc' ? <ArrowUp size={13} /> : <ArrowDown size={13} />
                          ) : (
                            <ArrowUpDown size={12} className="text-slate-600" />
                          )}
                        </div>
                      </th>
                      <th
                        onClick={() => toggleSort('status')}
                        className="py-3 px-3 w-32 cursor-pointer hover:text-white transition-colors"
                      >
                        <div className="flex items-center gap-1.5">
                          <span>Action</span>
                          {sortField === 'status' && (
                            sortOrder === 'asc' ? <ArrowUp size={13} /> : <ArrowDown size={13} />
                          )}
                        </div>
                      </th>
                      <th className="py-3 px-3 w-28 text-slate-400">Installed</th>
                      <th
                        onClick={() => toggleSort('latest_version')}
                        className="py-3 px-3 w-32 cursor-pointer hover:text-white transition-colors"
                      >
                        <div className="flex items-center gap-1.5">
                          <span>Latest Version</span>
                          {sortField === 'latest_version' && (
                            sortOrder === 'asc' ? <ArrowUp size={13} /> : <ArrowDown size={13} />
                          )}
                        </div>
                      </th>
                      <th className="py-3 px-3 w-24 text-slate-400">Source</th>
                      <th
                        onClick={() => toggleSort('author')}
                        className="py-3 px-3 w-36 cursor-pointer hover:text-white transition-colors"
                      >
                        <div className="flex items-center gap-1.5">
                          <span>Author</span>
                          {sortField === 'author' && (
                            sortOrder === 'asc' ? <ArrowUp size={13} /> : <ArrowDown size={13} />
                          )}
                        </div>
                      </th>
                      <th className="py-3 px-3 w-10 text-center"></th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-[#202636]">
                    {sorted.map((addon) => {
                      const isSelected = selectedIds.has(addon.id);

                      return (
                        <tr
                          key={addon.id}
                          onClick={() => onSelectAddon && onSelectAddon(addon.id)}
                          onContextMenu={(e) => handleContextMenu(e, addon)}
                          className={`hover:bg-[#1a1e2b] transition-colors cursor-pointer group ${
                            isSelected ? 'bg-amber-500/5' : ''
                          }`}
                        >
                          {/* Checkbox */}
                          <td
                            className="py-2.5 px-3.5 text-center"
                            onClick={(e) => handleToggleSelect(addon.id, e)}
                          >
                            <button className="text-slate-400 hover:text-white transition-colors">
                              {isSelected ? (
                                <CheckSquare size={15} className="text-amber-400" />
                              ) : (
                                <Square size={15} />
                              )}
                            </button>
                          </td>

                          {/* Name + Subtitle */}
                          <td className="py-2.5 px-3 min-w-[200px]">
                            <div className="flex items-center gap-3">
                              {renderAvatar(addon, 'w-8 h-8 text-[11px]')}
                              <div className="min-w-0 flex-1">
                                <div className="flex items-center gap-1.5 flex-wrap">
                                  <p className="font-bold text-white group-hover:text-amber-400 transition-colors truncate">
                                    {addon.name}
                                  </p>
                                  {renderInterfaceBadge(addon)}
                                  {renderCheckErrorBadge(addon)}
                                </div>
                                <p className="text-[10px] text-slate-500 truncate font-mono">
                                  {addon.folders[0] || addon.id.replace('local:', '')}
                                </p>
                              </div>
                            </div>
                          </td>

                          {/* Action Button */}
                          <td className="py-2.5 px-3" onClick={(e) => e.stopPropagation()}>
                            {renderActionButton(addon, true)}
                          </td>

                          {/* Installed Version */}
                          <td className="py-2.5 px-3 font-mono text-slate-300">
                            {addon.installed_version || '—'}
                          </td>

                          {/* Latest Version */}
                          <td className="py-2.5 px-3 font-mono text-amber-400/90 font-medium truncate">
                            {addon.latest_version || '—'}
                          </td>

                          {/* Source */}
                          <td className="py-2.5 px-3">
                            {renderSourceBadge(addon.source)}
                          </td>

                          {/* Author */}
                          <td className="py-2.5 px-3 text-slate-400 truncate">
                            {addon.author}
                          </td>

                          {/* Options Menu Button (...) */}
                          <td className="py-2.5 px-2 text-center" onClick={(e) => e.stopPropagation()}>
                            <button
                              onClick={(e) => handleContextMenu(e, addon)}
                              className="text-slate-500 hover:text-white p-1 rounded-lg hover:bg-[#252c3d] transition-colors"
                              title="More options (or right click)"
                            >
                              <MoreVertical size={15} />
                            </button>
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
            </div>
          )}

          {/* ================= LIST VIEW (Detailed Cards) ================= */}
          {viewMode === 'list' && (
            <div className="space-y-2.5">
              {sorted.map((addon) => {
                const isSelected = selectedIds.has(addon.id);

                return (
                  <div
                    key={addon.id}
                    onClick={() => onSelectAddon && onSelectAddon(addon.id)}
                    onContextMenu={(e) => handleContextMenu(e, addon)}
                    className={`p-4 rounded-2xl bg-[#161922] border border-[#262c3d] hover:border-[#384259] hover:bg-[#1a1e29] transition-all flex flex-col md:flex-row md:items-center justify-between gap-4 group cursor-pointer ${
                      isSelected ? 'ring-1 ring-amber-500/40 bg-amber-500/5' : ''
                    }`}
                  >
                    {/* Left: Info */}
                    <div className="flex items-start gap-3.5 min-w-0 flex-1">
                      {/* Checkbox */}
                      <button
                        onClick={(e) => handleToggleSelect(addon.id, e)}
                        className="text-slate-500 hover:text-white pt-1 transition-colors"
                      >
                        {isSelected ? (
                          <CheckSquare size={16} className="text-amber-400" />
                        ) : (
                          <Square size={16} />
                        )}
                      </button>

                      {renderAvatar(addon, 'w-11 h-11 text-sm')}

                      {/* Text Details */}
                      <div className="min-w-0 flex-1 space-y-1">
                        <div className="flex items-center gap-2 flex-wrap">
                          <h3 className="text-sm font-bold text-white group-hover:text-amber-400 transition-colors truncate">
                            {addon.name}
                          </h3>

                          {renderSourceBadge(addon.source)}

                          <span className="text-[11px] text-slate-400">by {addon.author}</span>
                          {renderInterfaceBadge(addon)}
                          {renderCheckErrorBadge(addon)}
                        </div>

                        {addon.summary && (
                          <p className="text-xs text-slate-400 line-clamp-1">{addon.summary}</p>
                        )}

                        {/* Folders in AddOns */}
                        {addon.folders && addon.folders.length > 0 && (
                          <div className="flex items-center gap-1.5 text-[10px] text-slate-500 flex-wrap pt-0.5">
                            <Folder size={11} className="text-slate-600" />
                            <span>Folders:</span>
                            {addon.folders.slice(0, 3).map((f) => (
                              <span
                                key={f}
                                className="bg-[#0d0f15] text-slate-400 px-1.5 py-0.5 rounded border border-[#262c3d]"
                              >
                                {f}
                              </span>
                            ))}
                            {addon.folders.length > 3 && (
                              <span className="text-slate-600">+{addon.folders.length - 3} more</span>
                            )}
                          </div>
                        )}
                      </div>
                    </div>

                    {/* Right: Versions & Actions */}
                    <div
                      className="flex items-center gap-3.5 shrink-0 self-end md:self-center"
                      onClick={(e) => e.stopPropagation()}
                    >
                      <div className="text-right">
                        <div className="flex items-center gap-1.5 justify-end">
                          <span className="text-[11px] text-slate-500">Installed:</span>
                          <span className="text-xs font-mono font-medium text-slate-300">
                            {addon.installed_version || 'Not Installed'}
                          </span>
                        </div>
                        {addon.latest_version && (
                          <div className="text-[10px] text-slate-500">
                            Latest: <span className="text-amber-400/90 font-mono">{addon.latest_version}</span>
                          </div>
                        )}
                      </div>

                      {renderActionButton(addon)}

                      {/* 3-dots Menu Button */}
                      <button
                        onClick={(e) => handleContextMenu(e, addon)}
                        className="text-slate-500 hover:text-white p-2 rounded-xl hover:bg-[#252c3d] transition-colors"
                        title="Right click menu"
                      >
                        <MoreVertical size={16} />
                      </button>
                    </div>
                  </div>
                );
              })}
            </div>
          )}

          {/* ================= TILES / GRID VIEW ================= */}
          {viewMode === 'tiles' && (
            <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 xl:grid-cols-4 gap-3.5">
              {sorted.map((addon) => {
                const isSelected = selectedIds.has(addon.id);

                return (
                  <div
                    key={addon.id}
                    onClick={() => onSelectAddon && onSelectAddon(addon.id)}
                    onContextMenu={(e) => handleContextMenu(e, addon)}
                    className={`p-3.5 rounded-2xl bg-[#161922] border border-[#262c3d] hover:border-amber-500/40 hover:bg-[#1a1e29] transition-all flex flex-col justify-between gap-3 group cursor-pointer relative shadow-lg ${
                      isSelected ? 'ring-2 ring-amber-500/50 bg-amber-500/5' : ''
                    }`}
                  >
                    {/* Top Row: Checkbox, Avatar, 3-dots */}
                    <div className="flex items-start justify-between gap-2">
                      <div className="flex items-center gap-2.5">
                        <button
                          onClick={(e) => handleToggleSelect(addon.id, e)}
                          className="text-slate-500 hover:text-white transition-colors"
                        >
                          {isSelected ? (
                            <CheckSquare size={15} className="text-amber-400" />
                          ) : (
                            <Square size={15} />
                          )}
                        </button>
                        {renderAvatar(addon, 'w-11 h-11 text-sm')}
                      </div>

                      <button
                        onClick={(e) => {
                          e.stopPropagation();
                          handleContextMenu(e, addon);
                        }}
                        className="text-slate-500 hover:text-white p-1 rounded-lg hover:bg-[#252c3d] transition-colors"
                      >
                        <MoreVertical size={15} />
                      </button>
                    </div>

                    {/* Middle: Title & Author */}
                    <div className="space-y-0.5">
                      <h4 className="text-xs font-bold text-white group-hover:text-amber-400 transition-colors line-clamp-1">
                        {addon.name}
                      </h4>
                      <p className="text-[11px] text-slate-400 truncate">by {addon.author}</p>
                    </div>

                    {/* Bottom: Version & Action Button */}
                    <div className="pt-2 border-t border-[#23293a] flex items-center justify-between gap-2">
                      <span className="text-[10px] font-mono text-slate-400 truncate">
                        v{addon.installed_version || 'none'}
                      </span>
                      <div onClick={(e) => e.stopPropagation()}>
                        {renderActionButton(addon, true)}
                      </div>
                    </div>
                  </div>
                );
              })}
            </div>
          )}

          {/* ================= GROUPED VIEW ================= */}
          {viewMode === 'grouped' && (
            <div className="space-y-4">
              {[
                {
                  key: 'updates',
                  title: 'Updates Available',
                  badgeClass: 'bg-emerald-500/15 text-emerald-400 border-emerald-500/30',
                  items: sorted.filter((a) => isAddonUpdatable(a)),
                },
                {
                  key: 'uptodate',
                  title: 'Up to Date',
                  badgeClass: 'bg-[#222736] text-slate-300 border-[#2d3448]',
                  items: sorted.filter((a) => !isAddonUpdatable(a) && !a.ignored),
                },
                {
                  key: 'ignored',
                  title: 'Ignored from Updates',
                  badgeClass: 'bg-slate-800 text-slate-400 border-slate-700',
                  items: sorted.filter((a) => a.ignored),
                },
              ]
                .filter((group) => group.items.length > 0)
                .map((group) => {
                  const isCollapsed = Boolean(collapsedGroups[group.key]);

                  return (
                    <div
                      key={group.key}
                      className="bg-[#161922] border border-[#262c3d] rounded-2xl overflow-hidden shadow-lg"
                    >
                      {/* Group Header */}
                      <button
                        onClick={() => toggleGroup(group.key)}
                        className="w-full px-4 py-3 bg-[#12141c] flex items-center justify-between border-b border-[#242b3d] hover:bg-[#151823] transition-colors"
                      >
                        <div className="flex items-center gap-2.5">
                          {isCollapsed ? (
                            <ChevronRight size={16} className="text-slate-400" />
                          ) : (
                            <ChevronDown size={16} className="text-slate-400" />
                          )}
                          <span className="font-bold text-xs text-white">{group.title}</span>
                          <span
                            className={`text-[10px] font-bold px-2 py-0.5 rounded-full border ${group.badgeClass}`}
                          >
                            {group.items.length}
                          </span>
                        </div>
                      </button>

                      {/* Group Body (CurseForge Table inside group) */}
                      {!isCollapsed && (
                        <div className="divide-y divide-[#202636]">
                          {group.items.map((addon) => {
                            return (
                              <div
                                key={addon.id}
                                onClick={() => onSelectAddon && onSelectAddon(addon.id)}
                                onContextMenu={(e) => handleContextMenu(e, addon)}
                                className="px-4 py-2.5 flex items-center justify-between gap-4 hover:bg-[#1a1e2b] transition-colors cursor-pointer group"
                              >
                                <div className="flex items-center gap-3 min-w-0 flex-1">
                                  {renderAvatar(addon, 'w-8 h-8 text-[11px]')}
                                  <div className="min-w-0">
                                    <p className="font-bold text-xs text-white group-hover:text-amber-400 transition-colors truncate">
                                      {addon.name}
                                    </p>
                                    <p className="text-[10px] text-slate-500">by {addon.author}</p>
                                  </div>
                                </div>

                                <div className="flex items-center gap-4 shrink-0" onClick={(e) => e.stopPropagation()}>
                                  <span className="text-xs font-mono text-slate-400 hidden sm:inline">
                                    v{addon.installed_version || 'none'}
                                  </span>
                                  {renderActionButton(addon, true)}
                                  <button
                                    onClick={(e) => handleContextMenu(e, addon)}
                                    className="text-slate-500 hover:text-white p-1 rounded-lg hover:bg-[#252c3d]"
                                  >
                                    <MoreVertical size={14} />
                                  </button>
                                </div>
                              </div>
                            );
                          })}
                        </div>
                      )}
                    </div>
                  );
                })}
            </div>
          )}
        </>
      )}

      {/* Floating Right-Click Context Menu */}
      {contextMenu && (
        <AddonContextMenu
          x={contextMenu.x}
          y={contextMenu.y}
          addon={contextMenu.addon}
          onClose={() => setContextMenu(null)}
          onSelectAddon={(slug) => {
            onSelectAddon && onSelectAddon(slug);
            setContextMenu(null);
          }}
          onReinstall={(id) => {
            onInstallOrUpdate(id);
            setContextMenu(null);
          }}
          onDelete={(id) => {
            onDelete(id);
            setContextMenu(null);
          }}
          onUpdateAddon={(updated) => {
            onUpdateAddon && onUpdateAddon(updated);
          }}
          onOpenLinkSource={(addon) => {
            setAddonToLink(addon);
          }}
          onAdoptAddon={onAdoptAddon}
          onToggleHidden={onToggleHidden}
          onRequestConfirm={onRequestConfirm}
          showToast={showToast}
        />
      )}

      {/* Link Remote Source Modal */}
      <LinkSourceModal
        isOpen={Boolean(addonToLink)}
        addon={addonToLink}
        onClose={() => setAddonToLink(null)}
        onUpdateAddon={(updated) => {
          onUpdateAddon && onUpdateAddon(updated);
        }}
        showToast={showToast}
      />
    </div>
  );
};
