import React, { useState, useEffect } from 'react';
import type { FlavorInfo, GameFlavor, GitHubRateLimit, Settings } from '../types';
import { invoke } from '@tauri-apps/api/core';
import { open } from '@tauri-apps/plugin-dialog';
import { X, Folder, Sparkles, Key, Check, AlertCircle, Layout, Gamepad2 } from 'lucide-react';

interface Props {
  isOpen: boolean;
  onClose: () => void;
  settings: Settings;
  detectedFlavors: FlavorInfo[];
  onSave: (newSettings: Settings) => void;
}

const FLAVOR_OPTIONS: Array<{ id: GameFlavor; label: string; folder: string; hint: string }> = [
  { id: 'retail', label: 'Retail', folder: '_retail_', hint: '11.x / 12.x' },
  { id: 'forever', label: 'WoW Forever', folder: '_forever_', hint: '1.60.x (160xx)' },
  { id: 'classic_era', label: 'Classic Era', folder: '_classic_era_', hint: '1.15.x (115xx)' },
  { id: 'classic', label: 'Classic Progression', folder: '_classic_', hint: '4.4.x / 5.5.x' },
];

export const SettingsModal: React.FC<Props> = ({
  isOpen,
  onClose,
  settings,
  detectedFlavors,
  onSave,
}) => {
  const [wowRootPath, setWowRootPath] = useState(settings.wow_root_path || settings.wow_path || '');
  const [flavorPaths, setFlavorPaths] = useState<Record<string, string>>(settings.flavor_paths || {});
  const [githubToken, setGithubToken] = useState(settings.github_token || '');
  const [detailsViewMode, setDetailsViewMode] = useState<'full' | 'drawer'>(
    (settings.details_view_mode as 'full' | 'drawer') || 'full'
  );
  const [gameFlavor, setGameFlavor] = useState<GameFlavor>(
    (settings.game_flavor as GameFlavor) || 'retail'
  );
  const [autoUpdateAddons, setAutoUpdateAddons] = useState(Boolean(settings.auto_update_addons));
  const [statusMsg, setStatusMsg] = useState<{ text: string; type: 'success' | 'error' } | null>(null);
  const [detecting, setDetecting] = useState(false);
  const [rateLimit, setRateLimit] = useState<GitHubRateLimit | null>(null);

  useEffect(() => {
    if (!isOpen) return;
    setWowRootPath(settings.wow_root_path || settings.wow_path || '');
    setFlavorPaths({ ...(settings.flavor_paths || {}) });
    setGithubToken(settings.github_token || '');
    setDetailsViewMode((settings.details_view_mode as 'full' | 'drawer') || 'full');
    setGameFlavor((settings.game_flavor as GameFlavor) || 'retail');
    setAutoUpdateAddons(Boolean(settings.auto_update_addons));
    setStatusMsg(null);

    invoke<GitHubRateLimit>('get_github_rate_limit')
      .then((rl) => setRateLimit(rl))
      .catch(() => {});
  }, [isOpen, settings]);

  if (!isOpen) return null;

  const handleBrowseRoot = async () => {
    try {
      const selected = await open({
        directory: true,
        multiple: false,
        title: 'Select World of Warcraft Root Directory (containing _retail_, _forever_, _classic_)',
      });

      if (selected && typeof selected === 'string') {
        setWowRootPath(selected);
      }
    } catch (e) {
      console.error(e);
    }
  };

  const handleBrowseFlavorOverride = async (flavorId: GameFlavor, label: string) => {
    try {
      const selected = await open({
        directory: true,
        multiple: false,
        title: `Select Custom Directory for ${label}`,
      });
      if (selected && typeof selected === 'string') {
        setFlavorPaths((prev) => ({ ...prev, [flavorId]: selected }));
      }
    } catch (e) {
      console.error(e);
    }
  };

  const handleAutoDetect = async () => {
    setDetecting(true);
    setStatusMsg(null);
    try {
      const detected = await invoke<string | null>('auto_detect_wow_path');
      if (detected) {
        setWowRootPath(detected);
        setStatusMsg({ text: `Detected WoW Root at: ${detected}`, type: 'success' });
      } else {
        setStatusMsg({ text: 'Could not auto-detect WoW directory. Please browse manually.', type: 'error' });
      }
    } catch (e) {
      setStatusMsg({ text: 'Auto-detect failed. Please browse manually.', type: 'error' });
    } finally {
      setDetecting(false);
    }
  };

  const handleSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    const cleanedOverrides: Record<string, string> = {};
    for (const [k, v] of Object.entries(flavorPaths)) {
      if (v && v.trim()) cleanedOverrides[k] = v.trim();
    }

    const updated: Settings = {
      wow_path: settings.wow_path || '',
      wow_root_path: wowRootPath.trim() ? wowRootPath.trim() : null,
      flavor_paths: cleanedOverrides,
      github_token: githubToken.trim() ? githubToken.trim() : null,
      details_view_mode: detailsViewMode,
      game_flavor: gameFlavor,
      auto_update_addons: autoUpdateAddons,
    };
    onSave(updated);
    onClose();
  };

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/75 backdrop-blur-sm p-4">
      <div className="bg-[#161922] border border-[#262c3d] rounded-2xl w-full max-w-xl shadow-2xl overflow-hidden animate-in fade-in zoom-in-95 duration-200">
        {/* Header */}
        <div className="flex items-center justify-between px-6 py-4 border-b border-[#262c3d]">
          <div className="flex items-center gap-2">
            <div className="w-8 h-8 rounded-lg bg-amber-500/10 border border-amber-500/30 flex items-center justify-center text-amber-400">
              ⚙️
            </div>
            <div>
              <h2 className="text-base font-bold text-white">Application Settings</h2>
              <p className="text-xs text-slate-400">Customize WoW directories and display modes</p>
            </div>
          </div>
          <button
            onClick={onClose}
            className="text-slate-400 hover:text-white p-1 rounded-lg hover:bg-[#202534] transition-colors"
          >
            <X size={18} />
          </button>
        </div>

        {/* Form Body */}
        <form onSubmit={handleSubmit} className="p-6 space-y-5 max-h-[75vh] overflow-y-auto">
          {/* WoW Root Directory Section */}
          <div className="space-y-2">
            <div className="flex items-center justify-between">
              <label className="text-xs font-bold text-slate-200 flex items-center gap-1.5">
                <Folder size={14} className="text-amber-400" />
                World of Warcraft Root Directory
              </label>
              <button
                type="button"
                onClick={handleAutoDetect}
                disabled={detecting}
                className="text-[11px] text-amber-400 hover:text-amber-300 flex items-center gap-1 bg-amber-500/10 hover:bg-amber-500/20 px-2.5 py-1 rounded-md transition-colors"
              >
                <Sparkles size={11} />
                {detecting ? 'Scanning...' : 'Auto-Detect'}
              </button>
            </div>
            <p className="text-[11px] text-slate-400">
              Select your main <code className="text-amber-300 bg-[#0d0f15] px-1 py-0.5 rounded">World of Warcraft</code> folder (auto-detects{' '}
              <code className="text-amber-300 bg-[#0d0f15] px-1 py-0.5 rounded">_retail_</code>,{' '}
              <code className="text-amber-300 bg-[#0d0f15] px-1 py-0.5 rounded">_forever_</code>,{' '}
              <code className="text-amber-300 bg-[#0d0f15] px-1 py-0.5 rounded">_classic_era_</code>, and{' '}
              <code className="text-amber-300 bg-[#0d0f15] px-1 py-0.5 rounded">_classic_</code>).
            </p>

            <div className="flex gap-2">
              <input
                type="text"
                value={wowRootPath}
                onChange={(e) => setWowRootPath(e.target.value)}
                placeholder="e.g. C:\Program Files (x86)\World of Warcraft"
                className="flex-1 bg-[#0d0f15] border border-[#262c3d] rounded-xl px-4 py-2 text-xs text-white placeholder-slate-500 focus:outline-none focus:border-amber-500"
              />
              <button
                type="button"
                onClick={handleBrowseRoot}
                className="bg-[#202534] hover:bg-[#2b3245] text-white px-3.5 py-2 rounded-xl text-xs font-semibold border border-[#2e354a] flex items-center gap-1.5 shrink-0"
              >
                <Folder size={14} />
                Browse
              </button>
            </div>
          </div>

          {/* Target Game Flavor & Per-Flavor Overrides */}
          <div className="space-y-3 pt-3 border-t border-[#262c3d]/60">
            <label className="text-xs font-bold text-slate-200 flex items-center gap-1.5">
              <Gamepad2 size={14} className="text-emerald-400" />
              Active Game Flavor & Custom Folder Overrides
            </label>
            <div className="grid grid-cols-2 gap-2">
              {FLAVOR_OPTIONS.map((opt) => {
                const info = detectedFlavors.find((f) => f.id === opt.id);
                const isSelected = gameFlavor === opt.id;
                const isDetected = Boolean(info?.detected);
                return (
                  <button
                    key={opt.id}
                    type="button"
                    onClick={() => setGameFlavor(opt.id)}
                    className={`p-2.5 rounded-xl text-left border transition-colors ${
                      isSelected
                        ? 'bg-amber-500/15 text-amber-300 border-amber-500/50'
                        : 'bg-[#0d0f15] text-slate-300 border-[#262c3d] hover:border-slate-600'
                    }`}
                  >
                    <div className="flex items-center justify-between gap-2">
                      <span className="text-xs font-bold">{opt.label}</span>
                      <span
                        className={`text-[10px] px-1.5 py-0.5 rounded-full ${
                          isDetected
                            ? 'bg-emerald-500/15 text-emerald-400'
                            : 'bg-slate-800 text-slate-500'
                        }`}
                      >
                        {isDetected ? 'Detected' : 'Not Found'}
                      </span>
                    </div>
                    <div className="text-[10px] text-slate-400 mt-0.5 font-mono">
                      {opt.folder} • {opt.hint}
                    </div>
                  </button>
                );
              })}
            </div>

            {/* Optional per-flavor override inputs */}
            <div className="space-y-2 pt-1">
              <p className="text-[11px] text-slate-400">
                Optional custom path overrides (leave blank to auto-resolve from WoW Root):
              </p>
              {FLAVOR_OPTIONS.map((opt) => (
                <div key={opt.id} className="flex items-center gap-2">
                  <span className="w-28 text-[11px] font-semibold text-slate-300 shrink-0 truncate">
                    {opt.label}
                  </span>
                  <input
                    type="text"
                    value={flavorPaths[opt.id] || ''}
                    onChange={(e) =>
                      setFlavorPaths((prev) => ({ ...prev, [opt.id]: e.target.value }))
                    }
                    placeholder={`Auto (${opt.folder})`}
                    className="flex-1 bg-[#0d0f15] border border-[#262c3d] rounded-lg px-3 py-1.5 text-[11px] text-white placeholder-slate-600 focus:outline-none focus:border-amber-500 font-mono"
                  />
                  <button
                    type="button"
                    onClick={() => handleBrowseFlavorOverride(opt.id, opt.label)}
                    className="bg-[#202534] hover:bg-[#2b3245] text-slate-300 px-2.5 py-1.5 rounded-lg text-[11px] border border-[#2e354a] shrink-0"
                  >
                    Browse
                  </button>
                </div>
              ))}
            </div>
          </div>

          {/* Details View Mode Selection */}
          <div className="space-y-2 pt-3 border-t border-[#262c3d]/60">
            <label className="text-xs font-bold text-slate-200 flex items-center gap-1.5">
              <Layout size={14} className="text-cyan-400" />
              Addon Details Presentation
            </label>
            <div className="grid grid-cols-2 gap-2.5">
              <button
                type="button"
                onClick={() => setDetailsViewMode('full')}
                className={`p-3 rounded-xl border text-left transition-all ${
                  detailsViewMode === 'full'
                    ? 'bg-amber-500/10 border-amber-500/50 text-white'
                    : 'bg-[#0d0f15] border-[#262c3d] text-slate-400 hover:text-white'
                }`}
              >
                <div className="text-xs font-bold">Full Page (Default)</div>
                <div className="text-[11px] text-slate-500 mt-0.5">
                  Opens addon profile as a dedicated full screen with breadcrumbs.
                </div>
              </button>

              <button
                type="button"
                onClick={() => setDetailsViewMode('drawer')}
                className={`p-3 rounded-xl border text-left transition-all ${
                  detailsViewMode === 'drawer'
                    ? 'bg-amber-500/10 border-amber-500/50 text-white'
                    : 'bg-[#0d0f15] border-[#262c3d] text-slate-400 hover:text-white'
                }`}
              >
                <div className="text-xs font-bold">Side Drawer (CurseForge style)</div>
                <div className="text-[11px] text-slate-500 mt-0.5">
                  Slides in from the right edge while keeping your current list visible.
                </div>
              </button>
            </div>
          </div>



          {/* Auto-Update Addons Section */}
          <div className="space-y-2 pt-3 border-t border-[#262c3d]/60">
            <div className="flex items-center justify-between">
              <div>
                <label className="text-xs font-bold text-slate-200 flex items-center gap-1.5">
                  <Sparkles size={14} className="text-amber-400" />
                  Auto-Update Addons
                </label>
                <p className="text-[11px] text-slate-400">
                  Automatically download and install updates in background when detected.
                </p>
              </div>

              <button
                type="button"
                onClick={() => setAutoUpdateAddons(!autoUpdateAddons)}
                className={`relative inline-flex h-6 w-11 shrink-0 cursor-pointer rounded-full border-2 border-transparent transition-colors duration-200 ease-in-out focus:outline-none ${
                  autoUpdateAddons ? 'bg-amber-500' : 'bg-slate-700'
                }`}
              >
                <span
                  className={`pointer-events-none inline-block h-5 w-5 transform rounded-full bg-white shadow-lg ring-0 transition duration-200 ease-in-out ${
                    autoUpdateAddons ? 'translate-x-5' : 'translate-x-0'
                  }`}
                />
              </button>
            </div>
          </div>

          {/* GitHub Token Section */}
          <div className="space-y-2 pt-3 border-t border-[#262c3d]/60">
            <div className="flex items-center justify-between gap-2">
              <label className="text-xs font-bold text-slate-200 flex items-center gap-1.5">
                <Key size={14} className="text-purple-400" />
                GitHub Personal Access Token (Optional)
              </label>
              {rateLimit && rateLimit.remaining != null && rateLimit.limit != null && (
                <span
                  className={`text-[10px] font-mono px-2 py-0.5 rounded-md border ${
                    rateLimit.remaining <= 10
                      ? 'bg-rose-500/10 text-rose-400 border-rose-500/30'
                      : 'bg-emerald-500/10 text-emerald-400 border-emerald-500/30'
                  }`}
                  title={
                    rateLimit.reset_at
                      ? `Resets at ${new Date(rateLimit.reset_at * 1000).toLocaleTimeString()}`
                      : undefined
                  }
                >
                  API Quota: {rateLimit.remaining}/{rateLimit.limit}
                  {rateLimit.authenticated ? ' (PAT)' : ''}
                </span>
              )}
            </div>
            <p className="text-[11px] text-slate-400">
              Raises GitHub API quota from <strong>60</strong> to <strong>5,000 req/hr</strong> and enables private addon repositories. ETag caching is active automatically.
            </p>
            <input
              type="password"
              value={githubToken}
              onChange={(e) => setGithubToken(e.target.value)}
              placeholder="ghp_xxxxxxxxxxxxxxxxxxxx"
              className="w-full bg-[#0d0f15] border border-[#262c3d] rounded-xl px-4 py-2 text-xs text-white placeholder-slate-500 focus:outline-none focus:border-purple-500"
            />
          </div>

          {statusMsg && (
            <div
              className={`flex items-center gap-2 p-3 rounded-xl text-xs ${
                statusMsg.type === 'success'
                  ? 'bg-emerald-500/10 text-emerald-400 border border-emerald-500/20'
                  : 'bg-rose-500/10 text-rose-400 border border-rose-500/20'
              }`}
            >
              {statusMsg.type === 'success' ? <Check size={14} /> : <AlertCircle size={14} />}
              {statusMsg.text}
            </div>
          )}

          {/* Footer Actions */}
          <div className="flex items-center justify-end gap-3 pt-4 border-t border-[#262c3d]">
            <button
              type="button"
              onClick={onClose}
              className="px-4 py-2 rounded-xl text-xs text-slate-400 hover:text-white hover:bg-[#202534] transition-colors"
            >
              Cancel
            </button>
            <button
              type="submit"
              className="px-5 py-2.5 rounded-xl text-xs font-bold bg-amber-500 hover:bg-amber-400 text-slate-950 transition-all shadow-lg shadow-amber-500/20 flex items-center gap-1.5"
            >
              <Check size={15} />
              Save Settings
            </button>
          </div>
        </form>
      </div>
    </div>
  );
};
