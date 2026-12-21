import React, { useState } from 'react';
import type { Addon, AddonDetails, AddonVersion, GameFlavor } from '../types';
import { invoke } from '@tauri-apps/api/core';
import {
  ArrowLeft,
  Download,
  ExternalLink,
  Calendar,
  CheckCircle2,
  Loader2,
  FileText,
  Image as ImageIcon,
  History,
  X,
  ChevronDown,
  ChevronUp,
  Tag,
  FolderOpen,
  ArrowUpCircle,
  Trash2,
  Globe,
  RotateCcw,
} from 'lucide-react';

interface Props {
  details: AddonDetails;
  installedAddon?: Addon | null;
  viewMode: 'full' | 'drawer';
  gameFlavor: GameFlavor;
  onClose: () => void;
  onInstallVersion: (version: string, downloadUrl: string) => void;
  onUpdateAddonNow?: (addonId: string) => void;
  onDeleteAddon?: (addonId: string) => void;
  onRequestConfirm: (opts: {
    title: string;
    message: string;
    confirmLabel?: string;
    danger?: boolean;
    onConfirm: () => void;
  }) => void;
  installing: boolean;
  showToast: (msg: string, type?: 'info' | 'error') => void;
}

const formatRelativeAge = (dateStr?: string | null): string | null => {
  if (!dateStr) return null;
  const parsed = Date.parse(dateStr);
  if (Number.isNaN(parsed)) return null;
  const diffMs = Date.now() - parsed;
  if (diffMs < 0) return 'Today';
  const days = Math.floor(diffMs / (1000 * 60 * 60 * 24));
  if (days === 0) return 'Today';
  if (days === 1) return '1 day ago';
  if (days < 30) return `${days} days ago`;
  const months = Math.floor(days / 30);
  if (months === 1) return '1 month ago';
  if (months < 12) return `${months} months ago`;
  const years = Math.floor(months / 12);
  return years === 1 ? '1 year ago' : `${years} years ago`;
};

const getSourceOpenLabel = (source: string): string => {
  switch (source.toLowerCase()) {
    case 'wago':
      return 'Open on Wago';
    case 'github':
      return 'Open on GitHub';
    case 'wowi':
      return 'Open on WoWInterface';
    case 'tukui':
      return 'Open on Tukui';
    default:
      return 'Open Source Page';
  }
};

const formatDownloadsDisplay = (raw?: string | null): string | null => {
  if (!raw) return null;
  if (/^\d+$/.test(raw.trim())) {
    return `${Number(raw.trim()).toLocaleString()} Total Downloads`;
  }
  return raw;
};

export const AddonDetailsView: React.FC<Props> = ({
  details,
  installedAddon,
  viewMode,
  gameFlavor,
  onClose,
  onInstallVersion,
  onUpdateAddonNow,
  onDeleteAddon,
  onRequestConfirm,
  installing,
  showToast,
}) => {
  const [activeSubTab, setActiveSubTab] = useState<'overview' | 'versions'>('overview');
  const [expandedChangelog, setExpandedChangelog] = useState<string | null>(null);
  const [selectedScreenshot, setSelectedScreenshot] = useState<string | null>(
    details.screenshots.length > 0 ? details.screenshots[0] : null
  );
  const [showAllFlavors, setShowAllFlavors] = useState(false);

  const isInstalled = Boolean(installedAddon && installedAddon.installed_version);
  const hasUpdate = Boolean(
    installedAddon &&
      installedAddon.has_update &&
      !installedAddon.ignored &&
      installedAddon.managed !== false
  );

  const canonicalSourceUrl = details.source_url || details.website_url || null;
  const distinctWebsiteUrl =
    details.website_url &&
    canonicalSourceUrl &&
    details.website_url.replace(/\/+$/, '') !== canonicalSourceUrl.replace(/\/+$/, '')
      ? details.website_url
      : null;

  const handleOpenExternal = (url: string) => {
    invoke('open_external_url', { url }).catch((err) => {
      showToast(`Failed to open link: ${err}`, 'error');
    });
  };

  const handleOpenFolder = async () => {
    if (!installedAddon) return;
    try {
      await invoke('open_addon_folder', { addonId: installedAddon.id });
    } catch (err: any) {
      showToast(`Could not open folder: ${err}`, 'error');
    }
  };

  const handleUninstallClick = () => {
    if (!installedAddon || !onDeleteAddon) return;
    onRequestConfirm({
      title: `Uninstall ${installedAddon.name}`,
      message: `Are you sure you want to uninstall "${installedAddon.name}"?\n\nThis will remove its folders from your Interface/AddOns directory and remove it from your vault.`,
      confirmLabel: 'Uninstall',
      danger: true,
      onConfirm: () => {
        onDeleteAddon(installedAddon.id);
        onClose();
      },
    });
  };

  // Filter versions by selected game branch
  const filteredVersions = details.versions.filter((ver) => {
    if (showAllFlavors) return true;

    const gv = ver.game_version.toLowerCase();
    if (gameFlavor === 'retail') {
      return gv.includes('retail') || (!gv.includes('classic') && !gv.includes('forever'));
    }
    if (gameFlavor === 'forever') {
      return gv.includes('forever');
    }
    if (gameFlavor === 'classic_era') {
      return gv.includes('classic era') || gv.includes('vanilla') || gv === 'classic';
    }
    if (gameFlavor === 'classic') {
      return gv.includes('classic');
    }
    return true;
  });

  const installedVersionIdx = installedAddon?.installed_version
    ? filteredVersions.findIndex((v) => v.version === installedAddon.installed_version)
    : -1;

  const handleVersionActionClick = (ver: AddonVersion, idx: number) => {
    const isCurrent = installedAddon?.installed_version === ver.version;
    const isRollback =
      Boolean(installedAddon?.installed_version) &&
      !isCurrent &&
      (installedVersionIdx !== -1 ? idx > installedVersionIdx : idx > 0);

    if (isRollback) {
      onRequestConfirm({
        title: `Rollback ${details.name} to ${ver.version}`,
        message: `You currently have version ${installedAddon?.installed_version} installed.\n\nInstall older version ${ver.version}${ver.release_date ? ` (released ${ver.release_date})` : ''}?`,
        confirmLabel: 'Rollback Version',
        danger: false,
        onConfirm: () => onInstallVersion(ver.version, ver.download_url),
      });
    } else {
      onInstallVersion(ver.version, ver.download_url);
    }
  };

  const containerClasses =
    viewMode === 'drawer'
      ? 'fixed inset-y-0 right-0 z-50 w-full max-w-2xl bg-[#12141c] border-l border-[#262c3d] shadow-2xl flex flex-col p-5 space-y-5 animate-in slide-in-from-right duration-200'
      : 'flex-1 flex flex-col bg-[#12141c] rounded-2xl border border-[#262c3d] p-6 space-y-6';

  const overlayClasses =
    viewMode === 'drawer' ? 'fixed inset-0 z-40 bg-black/60 backdrop-blur-sm' : '';

  const downloadsText = formatDownloadsDisplay(details.downloads);

  return (
    <>
      {viewMode === 'drawer' && <div className={overlayClasses} onClick={onClose} />}

      <div className={containerClasses}>
        {/* Top bar with Back button and Close */}
        <div className="flex items-center justify-between pb-4 border-b border-[#262c3d]">
          <button
            onClick={onClose}
            className="flex items-center gap-2 text-xs font-bold text-slate-400 hover:text-white bg-[#1a1e29] hover:bg-[#222736] px-3.5 py-1.5 rounded-xl border border-[#2e354a] transition-colors"
          >
            <ArrowLeft size={14} />
            Back
          </button>

          <div className="flex items-center gap-2">
            {canonicalSourceUrl && (
              <button
                onClick={() => handleOpenExternal(canonicalSourceUrl)}
                className="flex items-center gap-1.5 text-xs font-semibold text-cyan-300 hover:text-cyan-200 bg-cyan-500/10 hover:bg-cyan-500/20 px-3 py-1.5 rounded-xl border border-cyan-500/30 transition-colors"
              >
                <ExternalLink size={13} />
                <span>{getSourceOpenLabel(details.source)}</span>
              </button>
            )}

            {distinctWebsiteUrl && (
              <button
                onClick={() => handleOpenExternal(distinctWebsiteUrl)}
                className="flex items-center gap-1.5 text-xs font-semibold text-slate-300 hover:text-white bg-[#1a1e29] hover:bg-[#222736] px-3 py-1.5 rounded-xl border border-[#2e354a] transition-colors"
                title={distinctWebsiteUrl}
              >
                <Globe size={13} />
                <span>Website</span>
              </button>
            )}

            {viewMode === 'drawer' && (
              <button
                onClick={onClose}
                className="text-slate-400 hover:text-white p-1.5 rounded-lg hover:bg-[#202534]"
              >
                <X size={18} />
              </button>
            )}
          </div>
        </div>

        {/* Addon Header Banner */}
        <div className="flex flex-col sm:flex-row items-start sm:items-center justify-between gap-4 bg-[#161922] p-5 rounded-2xl border border-[#262c3d]">
          <div className="flex items-center gap-4 min-w-0">
            {details.image_url ? (
              <img
                src={details.image_url}
                alt={details.name}
                className="w-16 h-16 rounded-2xl object-cover bg-[#0d0f15] border border-[#262c3d] shrink-0"
              />
            ) : (
              <div className="w-16 h-16 rounded-2xl bg-gradient-to-br from-purple-500/20 to-amber-500/20 border border-purple-500/30 flex items-center justify-center text-amber-400 text-2xl shrink-0 font-black">
                {details.name.charAt(0)}
              </div>
            )}

            <div className="min-w-0 space-y-1">
              <div className="flex items-center gap-2 flex-wrap">
                <h2 className="text-lg font-black text-white truncate">{details.name}</h2>
                <span className="text-[10px] font-bold px-2 py-0.5 rounded-full bg-cyan-500/15 text-cyan-400 border border-cyan-500/30">
                  {details.source.toUpperCase()}
                </span>
              </div>
              <p className="text-xs text-slate-400">
                Created by <strong className="text-slate-200">{details.author}</strong>
              </p>
              {downloadsText && (
                <p className="text-[11px] text-slate-500">📥 {downloadsText}</p>
              )}
            </div>
          </div>

          {/* Action buttons in header */}
          <div className="flex items-center gap-2 flex-wrap shrink-0 self-end sm:self-center">
            {installedAddon && (
              <>
                <button
                  onClick={handleOpenFolder}
                  className="px-3 py-2 rounded-xl bg-[#202534] hover:bg-[#282f42] text-slate-200 border border-[#2e354a] text-xs font-semibold flex items-center gap-1.5 transition-colors"
                  title="Open installed addon folder in Explorer"
                >
                  <FolderOpen size={14} className="text-amber-400" />
                  <span>Open Folder</span>
                </button>

                {hasUpdate && onUpdateAddonNow && (
                  <button
                    onClick={() => onUpdateAddonNow(installedAddon.id)}
                    disabled={installing}
                    className="bg-emerald-500 hover:bg-emerald-400 text-slate-950 font-bold px-4 py-2 rounded-xl text-xs transition-all shadow-lg shadow-emerald-500/20 flex items-center gap-1.5 disabled:opacity-50"
                  >
                    {installing ? (
                      <>
                        <Loader2 size={14} className="animate-spin" />
                        <span>Updating...</span>
                      </>
                    ) : (
                      <>
                        <ArrowUpCircle size={14} />
                        <span>Update ({details.latest_version || installedAddon.latest_version})</span>
                      </>
                    )}
                  </button>
                )}

                {onDeleteAddon && (
                  <button
                    onClick={handleUninstallClick}
                    disabled={installing}
                    className="p-2 rounded-xl bg-rose-500/10 hover:bg-rose-500/20 text-rose-400 hover:text-rose-300 border border-rose-500/30 transition-colors disabled:opacity-50"
                    title="Uninstall addon"
                  >
                    <Trash2 size={15} />
                  </button>
                )}
              </>
            )}

            {details.download_url && !hasUpdate && (
              <button
                onClick={() =>
                  onInstallVersion(details.latest_version || 'latest', details.download_url!)
                }
                disabled={installing}
                className="bg-amber-500 hover:bg-amber-400 text-slate-950 font-bold px-5 py-2 rounded-xl text-xs transition-all shadow-lg shadow-amber-500/20 flex items-center gap-2 disabled:opacity-50"
              >
                {installing ? (
                  <>
                    <Loader2 size={15} className="animate-spin" />
                    Installing...
                  </>
                ) : isInstalled ? (
                  <>
                    <CheckCircle2 size={15} />
                    Installed ({installedAddon?.installed_version})
                  </>
                ) : (
                  <>
                    <Download size={15} />
                    Install ({details.latest_version || 'Latest'})
                  </>
                )}
              </button>
            )}
          </div>
        </div>

        {/* Tabs: Overview vs Versions */}
        <div className="flex border-b border-[#262c3d] gap-2">
          <button
            onClick={() => setActiveSubTab('overview')}
            className={`flex items-center gap-2 pb-3 px-3 text-xs font-bold border-b-2 transition-all ${
              activeSubTab === 'overview'
                ? 'border-amber-500 text-amber-400'
                : 'border-transparent text-slate-400 hover:text-slate-200'
            }`}
          >
            <FileText size={15} />
            Overview & Description
          </button>
          <button
            onClick={() => setActiveSubTab('versions')}
            className={`flex items-center gap-2 pb-3 px-3 text-xs font-bold border-b-2 transition-all ${
              activeSubTab === 'versions'
                ? 'border-amber-500 text-amber-400'
                : 'border-transparent text-slate-400 hover:text-slate-200'
            }`}
          >
            <History size={15} />
            Versions ({filteredVersions.length})
          </button>
        </div>

        {/* Tab 1: Overview */}
        {activeSubTab === 'overview' && (
          <div className="space-y-6 overflow-y-auto pr-1">
            {/* Screenshots Gallery (if available) */}
            {details.screenshots.length > 0 && (
              <div className="space-y-3">
                <h3 className="text-xs font-bold text-slate-300 uppercase tracking-wider flex items-center gap-1.5">
                  <ImageIcon size={14} className="text-amber-400" />
                  Screenshots & Preview
                </h3>

                {selectedScreenshot && (
                  <div className="rounded-2xl overflow-hidden border border-[#262c3d] bg-[#0d0f15] max-h-80 flex items-center justify-center">
                    <img
                      src={selectedScreenshot}
                      alt="Screenshot full preview"
                      className="max-h-80 w-auto object-contain"
                    />
                  </div>
                )}

                <div className="flex items-center gap-2.5 overflow-x-auto pb-2">
                  {details.screenshots.map((s, idx) => (
                    <img
                      key={idx}
                      src={s}
                      alt={`Thumbnail ${idx}`}
                      onClick={() => setSelectedScreenshot(s)}
                      className={`w-20 h-14 rounded-xl object-cover cursor-pointer border-2 transition-all shrink-0 ${
                        selectedScreenshot === s
                          ? 'border-amber-500 scale-105'
                          : 'border-[#262c3d] opacity-60 hover:opacity-100'
                      }`}
                    />
                  ))}
                </div>
              </div>
            )}

            {/* Description */}
            <div className="space-y-2">
              <h3 className="text-xs font-bold text-slate-300 uppercase tracking-wider">
                About this Addon
              </h3>
              <div className="bg-[#161922] p-5 rounded-2xl border border-[#262c3d] text-xs text-slate-300 leading-relaxed whitespace-pre-wrap font-sans">
                {details.description || details.summary || 'No detailed description provided.'}
              </div>
            </div>
          </div>
        )}

        {/* Tab 2: Full Version History & Rollback */}
        {activeSubTab === 'versions' && (
          <div className="space-y-3 overflow-y-auto pr-1">
            <div className="flex items-center justify-between text-xs text-slate-400">
              <span>
                Showing {filteredVersions.length} version(s) for{' '}
                <strong className="text-amber-400 uppercase">{gameFlavor}</strong>
              </span>

              <button
                onClick={() => setShowAllFlavors(!showAllFlavors)}
                className="text-slate-400 hover:text-white underline text-[11px]"
              >
                {showAllFlavors
                  ? 'Filter by active game flavor'
                  : `Show all branches (${details.versions.length})`}
              </button>
            </div>

            {filteredVersions.length === 0 ? (
              <div className="p-8 text-center bg-[#161922] rounded-xl text-slate-400 text-xs">
                No versions matching branch <strong>{gameFlavor}</strong>.
                <button
                  onClick={() => setShowAllFlavors(true)}
                  className="block mx-auto mt-2 text-amber-400 hover:underline"
                >
                  View all versions ({details.versions.length})
                </button>
              </div>
            ) : (
              <div className="bg-[#161922] border border-[#262c3d] rounded-2xl overflow-hidden divide-y divide-[#202636]">
                {filteredVersions.map((ver, idx) => {
                  const isCurrent = installedAddon?.installed_version === ver.version;
                  const isRollback =
                    Boolean(installedAddon?.installed_version) &&
                    !isCurrent &&
                    (installedVersionIdx !== -1 ? idx > installedVersionIdx : idx > 0);
                  const isExpanded = expandedChangelog === `${ver.version}-${idx}`;

                  const stab = ver.stability || 'Release';
                  const stabBadgeClass =
                    stab === 'Release'
                      ? 'bg-emerald-500/15 text-emerald-400 border-emerald-500/30'
                      : stab === 'Beta'
                      ? 'bg-amber-500/15 text-amber-400 border-amber-500/30'
                      : stab === 'Branch'
                      ? 'bg-purple-500/15 text-purple-300 border-purple-500/30'
                      : 'bg-rose-500/15 text-rose-400 border-rose-500/30';

                  const isForeverOnly =
                    ver.game_version.toLowerCase().includes('forever') &&
                    !ver.game_version.toLowerCase().includes('retail');

                  const relAge = formatRelativeAge(ver.release_date);

                  return (
                    <div key={`${ver.version}-${idx}`} className="p-4 space-y-3 hover:bg-[#1a1e2b]/60 transition-colors">
                      <div className="flex flex-col sm:flex-row sm:items-center justify-between gap-3">
                        <div className="space-y-1.5 min-w-0">
                          <div className="flex items-center gap-2 flex-wrap">
                            <span className="text-sm font-bold font-mono text-white">
                              {ver.version}
                            </span>

                            <span
                              className={`text-[10px] font-bold px-2 py-0.5 rounded-full border ${stabBadgeClass} flex items-center gap-1`}
                            >
                              <Tag size={10} />
                              {stab}
                            </span>

                            <span
                              className={`text-[10px] font-bold px-2 py-0.5 rounded-full border ${
                                isForeverOnly
                                  ? 'bg-amber-500/15 text-amber-400 border-amber-500/30'
                                  : 'bg-purple-500/15 text-purple-300 border-purple-500/30'
                              }`}
                            >
                              {ver.game_version}
                            </span>

                            {isCurrent && (
                              <span className="text-[10px] bg-emerald-500/20 text-emerald-400 border border-emerald-500/30 font-bold px-2 py-0.5 rounded-full">
                                Currently Installed
                              </span>
                            )}
                          </div>

                          {ver.release_date && (
                            <p className="text-[11px] text-slate-400 flex items-center gap-1.5">
                              <Calendar size={12} className="text-slate-500" />
                              <span>{ver.release_date}</span>
                              {relAge && (
                                <span className="text-slate-500">({relAge})</span>
                              )}
                            </p>
                          )}
                        </div>

                        <div className="flex items-center gap-2 shrink-0 self-end sm:self-center">
                          {ver.changelog && (
                            <button
                              onClick={() =>
                                setExpandedChangelog(
                                  isExpanded ? null : `${ver.version}-${idx}`
                                )
                              }
                              className="text-xs text-slate-400 hover:text-white flex items-center gap-1 bg-[#202534] px-2.5 py-1.5 rounded-lg border border-[#2e354a]"
                            >
                              Changelog
                              {isExpanded ? <ChevronUp size={13} /> : <ChevronDown size={13} />}
                            </button>
                          )}

                          <button
                            onClick={() => handleVersionActionClick(ver, idx)}
                            disabled={installing || !ver.download_url}
                            className={`font-bold px-3 py-1.5 rounded-lg text-xs transition-all border flex items-center gap-1.5 disabled:opacity-50 ${
                              isRollback
                                ? 'bg-amber-500/10 hover:bg-amber-500 hover:text-slate-950 text-amber-300 border-amber-500/30'
                                : 'bg-[#202534] hover:bg-amber-500 hover:text-slate-950 text-slate-200 border-[#2e354a] hover:border-amber-400'
                            }`}
                          >
                            {isRollback ? <RotateCcw size={13} /> : <Download size={13} />}
                            <span>
                              {isCurrent ? 'Reinstall' : isRollback ? 'Rollback' : 'Install'}
                            </span>
                          </button>
                        </div>
                      </div>

                      {isExpanded && ver.changelog && (
                        <div className="p-3 bg-[#0d0f15] rounded-lg border border-[#262c3d] text-xs text-slate-300 whitespace-pre-wrap font-mono max-h-60 overflow-y-auto">
                          {ver.changelog}
                        </div>
                      )}
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        )}
      </div>
    </>
  );
};
