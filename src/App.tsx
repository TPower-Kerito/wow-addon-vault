import { useState, useEffect, useRef } from 'react';
import { invoke } from '@tauri-apps/api/core';
import type {
  Settings,
  Addon,
  AddonDetails,
  ScannedAddon,
  AppUpdateInfo,
  FlavorInfo,
  GameFlavor,
  RematchSummary,
  UpdateCheckResult,
} from './types';
import { Navbar } from './components/Navbar';
import { AddonList } from './components/AddonList';
import { BrowseView, INITIAL_BROWSE_STATE, type BrowseState } from './components/BrowseView';
import { AddonDetailsView } from './components/AddonDetailsView';
import { SettingsModal } from './components/SettingsModal';
import { ScanImportModal } from './components/ScanImportModal';
import { SharePackModal } from './components/SharePackModal';
import { ConfirmDialog } from './components/ConfirmDialog';
import { AlertTriangle, Sparkles, Loader2, Download } from 'lucide-react';

export function App() {
  const [activeTab, setActiveTab] = useState<'my-addons' | 'browse'>('my-addons');
  const [settings, setSettings] = useState<Settings>({
    wow_path: '',
    wow_root_path: null,
    flavor_paths: {},
    github_token: null,
    details_view_mode: 'full',
    game_flavor: 'retail',
    auto_update_addons: false,
  });
  const [detectedFlavors, setDetectedFlavors] = useState<FlavorInfo[]>([]);
  const [addons, setAddons] = useState<Addon[]>([]);
  const flavorSwitchSeqRef = useRef(0);
  const [checkingUpdates, setCheckingUpdates] = useState(false);
  const [updatingAll, setUpdatingAll] = useState(false);
  const [rematching, setRematching] = useState(false);
  const [browseState, setBrowseState] = useState<BrowseState>(INITIAL_BROWSE_STATE);
  const [installingId, setInstallingId] = useState<string | null>(null);
  const [queuedIds, setQueuedIds] = useState<Set<string>>(new Set());
  const [failedIds, setFailedIds] = useState<Record<string, string>>({});

  // Selected addon for details page
  const [selectedDetails, setSelectedDetails] = useState<AddonDetails | null>(null);
  const [loadingDetails, setLoadingDetails] = useState(false);

  // Scan modal state
  const [isScanModalOpen, setIsScanModalOpen] = useState(false);
  const [scannedAddons, setScannedAddons] = useState<ScannedAddon[]>([]);
  const [scanningDisk, setScanningDisk] = useState(false);

  // Share Pack modal
  const [isSharePackOpen, setIsSharePackOpen] = useState(false);

  // Settings modal
  const [isSettingsOpen, setIsSettingsOpen] = useState(false);
  const [notification, setNotification] = useState<{ msg: string; type: 'info' | 'error' } | null>(
    null
  );
  const toastTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  // In-app Confirm Dialog
  const [confirmState, setConfirmState] = useState<{
    title: string;
    message: string;
    confirmLabel?: string;
    danger?: boolean;
    onConfirm: () => void;
  } | null>(null);

  const [appUpdate, setAppUpdate] = useState<AppUpdateInfo | null>(null);
  const [updatingApp, setUpdatingApp] = useState(false);
  const [updateAppError, setUpdateAppError] = useState<string | null>(null);

  useEffect(() => {
    loadInitialData();
  }, []);

  // Periodic background update check every 15 minutes (15 * 60 * 1000 ms)
  useEffect(() => {
    const FIFTEEN_MINUTES = 15 * 60 * 1000;
    const interval = setInterval(() => {
      if (addons.length > 0 && settings.wow_path && settings.wow_path.trim()) {
        executeCheckUpdates(Boolean(settings.auto_update_addons), true);
      }
    }, FIFTEEN_MINUTES);

    return () => clearInterval(interval);
  }, [addons.length, settings.wow_path, settings.auto_update_addons]);

  const loadInitialData = async () => {
    try {
      // Check for App Update in background
      invoke<AppUpdateInfo | null>('check_app_update')
        .then((up) => {
          if (up) setAppUpdate(up);
        })
        .catch(() => {});

      const loadedSettings = await invoke<Settings>('get_settings');
      setSettings(loadedSettings);

      const flavors = await invoke<FlavorInfo[]>('get_detected_flavors');
      setDetectedFlavors(flavors);

      const loadedAddons = await invoke<Addon[]>('get_addons');
      setAddons(loadedAddons);

      let effectiveSettings = loadedSettings;
      let effectivePath = loadedSettings.wow_path;

      if (!effectivePath || !effectivePath.trim()) {
        const detected = await invoke<string | null>('auto_detect_wow_path');
        if (detected) {
          const saved = await invoke<Settings>('save_settings', {
            settings: { ...loadedSettings, wow_root_path: detected },
          });
          setSettings(saved);
          effectiveSettings = saved;
          effectivePath = saved.wow_path;
          const refreshedFlavors = await invoke<FlavorInfo[]>('get_detected_flavors');
          setDetectedFlavors(refreshedFlavors);
        } else {
          setIsSettingsOpen(true);
        }
      }

      // Auto-check for addon updates on startup using freshly loaded settings (no stale closure)
      if (loadedAddons.length > 0 && effectivePath && effectivePath.trim()) {
        executeCheckUpdates(Boolean(effectiveSettings.auto_update_addons), true, effectiveSettings);
      }
    } catch (err) {
      console.error('Error loading initial data:', err);
    }
  };

  const showToast = (msg: string, type: 'info' | 'error' = 'info') => {
    if (toastTimerRef.current) {
      clearTimeout(toastTimerRef.current);
    }
    setNotification({ msg, type });
    toastTimerRef.current = setTimeout(() => {
      setNotification(null);
      toastTimerRef.current = null;
    }, type === 'error' ? 6000 : 4500);
  };

  const handleSaveSettings = async (newSettings: Settings) => {
    const seq = ++flavorSwitchSeqRef.current;
    try {
      const saved = await invoke<Settings>('save_settings', { settings: newSettings });
      if (seq !== flavorSwitchSeqRef.current) return;
      setSettings(saved);
      const [flavors, flavorAddons] = await Promise.all([
        invoke<FlavorInfo[]>('get_detected_flavors'),
        invoke<Addon[]>('get_addons'),
      ]);
      if (seq !== flavorSwitchSeqRef.current) return;
      setDetectedFlavors(flavors);
      setAddons(flavorAddons);
      setBrowseState((prev) => ({
        ...prev,
        page: 1,
        items: [],
        hasMore: true,
        lastQueryKey: '',
      }));
      setFailedIds({});
      showToast('Settings saved successfully!');
    } catch (err: any) {
      showToast(`Failed to save settings: ${err}`, 'error');
    }
  };

  const handleApplyAppUpdate = async () => {
    if (!appUpdate?.download_url) {
      invoke('open_external_url', {
        url: appUpdate?.html_url || 'https://github.com/TPower-Kerito/wow-addon-vault/releases',
      });
      return;
    }

    setUpdatingApp(true);
    setUpdateAppError(null);
    showToast('Downloading and installing app update... 🚀');

    try {
      await invoke('install_app_update', { downloadUrl: appUpdate.download_url });
    } catch (err: any) {
      console.error('Failed to apply app update:', err);
      setUpdateAppError(typeof err === 'string' ? err : 'Update installation failed.');
      setUpdatingApp(false);
    }
  };

  const handleGameFlavorChange = async (flavor: GameFlavor) => {
    const seq = ++flavorSwitchSeqRef.current;
    setSelectedDetails(null);
    const optimistic = { ...settings, game_flavor: flavor };
    setSettings(optimistic);
    try {
      const saved = await invoke<Settings>('save_settings', { settings: optimistic });
      if (seq !== flavorSwitchSeqRef.current) return;
      setSettings(saved);
      const [flavors, flavorAddons] = await Promise.all([
        invoke<FlavorInfo[]>('get_detected_flavors'),
        invoke<Addon[]>('get_addons'),
      ]);
      if (seq !== flavorSwitchSeqRef.current) return;
      setDetectedFlavors(flavors);
      setAddons(flavorAddons);
      setBrowseState((prev) => ({
        ...prev,
        page: 1,
        items: [],
        hasMore: true,
        lastQueryKey: '',
      }));
      const flavorMeta = flavors.find((f) => f.id === flavor);
      showToast(
        flavorMeta?.detected
          ? `Switched to ${flavorMeta.label} (${flavorAddons.length} addons)`
          : `Switched to ${flavorMeta?.label || flavor} (directory not detected yet)`
      );
    } catch (e) {
      console.error(e);
    }
  };

  const handleScanDisk = async () => {
    if (!settings.wow_path || !settings.wow_path.trim()) {
      setIsSettingsOpen(true);
      return;
    }

    setScanningDisk(true);
    try {
      const diskList = await invoke<ScannedAddon[]>('scan_disk_addons');
      setScannedAddons(diskList);
      setIsScanModalOpen(true);
      if (diskList.length === 0) {
        showToast('No addon folders found in Interface/AddOns.');
      }
    } catch (err: any) {
      showToast(`Scan error: ${err}`, 'error');
    } finally {
      setScanningDisk(false);
    }
  };

  const handleImportScanned = async (selected: ScannedAddon[]) => {
    try {
      const updated = await invoke<Addon[]>('import_scanned_addons', { scanned: selected });
      setAddons(updated);
      showToast(`Imported ${selected.length} addons into your Vault without downloading! 🛡️`);
    } catch (err: any) {
      showToast(`Failed to import addons: ${err}`, 'error');
    }
  };

  const isAddonUpdatable = (a: Addon) => {
    if (a.ignored) return false;
    if (a.managed === false || a.source === 'local') return false;
    if (!a.latest_version || a.latest_version === '-' || a.latest_version === 'none') return false;
    return Boolean(a.has_update);
  };

  // Sequential CurseForge-style batch update queue (prevents concurrent vault collisions)
  const runBatchUpdateQueue = async (ids: string[], label = 'Updates') => {
    const uniqueIds = Array.from(new Set(ids));
    if (uniqueIds.length === 0) return;

    const seq = flavorSwitchSeqRef.current;
    setUpdatingAll(true);
    setQueuedIds(new Set(uniqueIds));
    let succeeded = 0;
    let failed = 0;

    for (const id of uniqueIds) {
      if (seq !== flavorSwitchSeqRef.current) break;

      setQueuedIds((prev) => {
        const next = new Set(prev);
        next.delete(id);
        return next;
      });
      setInstallingId(id);
      setFailedIds((prev) => {
        if (!(id in prev)) return prev;
        const next = { ...prev };
        delete next[id];
        return next;
      });

      try {
        const updated = await invoke<Addon>('install_or_update', { addonId: id });
        if (seq !== flavorSwitchSeqRef.current) break;
        setAddons((prev) => prev.map((a) => (a.id === id ? updated : a)));
        succeeded++;
      } catch (err: any) {
        failed++;
        const msg = typeof err === 'string' ? err : 'Update failed';
        setFailedIds((prev) => ({ ...prev, [id]: msg }));
      }
    }

    if (seq === flavorSwitchSeqRef.current) {
      setInstallingId(null);
      setQueuedIds(new Set());
      setUpdatingAll(false);
      if (failed === 0) {
        showToast(`${label} completed for ${succeeded} addon(s)! 🎉`);
      } else {
        showToast(`${label}: ${succeeded} updated, ${failed} failed (hover Retry for details).`, 'error');
      }
    }
  };

  const executeCheckUpdates = async (
    autoUpdateIfFound = false,
    isBackground = false,
    overrideSettings?: Settings
  ) => {
    const seq = flavorSwitchSeqRef.current;
    const effectiveSettings = overrideSettings || settings;
    setCheckingUpdates(true);
    try {
      const checkResult = await invoke<UpdateCheckResult>('check_all_updates');
      if (seq !== flavorSwitchSeqRef.current) return;
      const refreshed = checkResult.addons;
      setAddons(refreshed);
      const toUpdate = refreshed.filter(isAddonUpdatable);
      const count = toUpdate.length;

      const summaryParts = [
        `Checked ${checkResult.checked}`,
        `${checkResult.updates_available} update${checkResult.updates_available === 1 ? '' : 's'} available`,
      ];
      if (checkResult.failed_count > 0) {
        summaryParts.push(`${checkResult.failed_count} failed`);
      }
      if (checkResult.skipped_unmanaged > 0) {
        summaryParts.push(`${checkResult.skipped_unmanaged} external skipped`);
      }

      if (count > 0) {
        if (autoUpdateIfFound && effectiveSettings.wow_path && effectiveSettings.wow_path.trim()) {
          showToast(`Auto-Update: Queuing ${count} addon(s)... 🚀`);
          await runBatchUpdateQueue(
            toUpdate.map((a) => a.id),
            'Auto-Update'
          );
        } else {
          showToast(summaryParts.join(' • '));
        }
      } else if (!isBackground) {
        showToast(
          summaryParts.join(' • '),
          checkResult.failed_count > 0 ? 'error' : 'info'
        );
      }
    } catch (err: any) {
      if (!isBackground) {
        showToast(`Error checking updates: ${err}`, 'error');
      }
    } finally {
      if (seq === flavorSwitchSeqRef.current) {
        setCheckingUpdates(false);
      }
    }
  };

  const handleCheckUpdates = () => executeCheckUpdates(Boolean(settings.auto_update_addons), false);

  const handleToggleAutoUpdate = async () => {
    const nextState = !settings.auto_update_addons;
    const updated = { ...settings, auto_update_addons: nextState };
    setSettings(updated);
    try {
      await invoke('save_settings', { settings: updated });
      showToast(
        nextState
          ? 'Auto-Update enabled! Addons will update in background when detected. 🚀'
          : 'Auto-Update disabled.'
      );
      if (nextState) {
        const toUpdate = addons.filter(isAddonUpdatable);
        if (toUpdate.length > 0) {
          handleUpdateAll();
        }
      }
    } catch (e) {
      console.error('Failed to save auto-update setting:', e);
    }
  };

  const handleInstallOrUpdate = async (id: string) => {
    if (!settings.wow_path || !settings.wow_path.trim()) {
      setIsSettingsOpen(true);
      return;
    }

    setInstallingId(id);
    setFailedIds((prev) => {
      if (!(id in prev)) return prev;
      const next = { ...prev };
      delete next[id];
      return next;
    });
    try {
      const updated = await invoke<Addon>('install_or_update', { addonId: id });
      setAddons((prev) => prev.map((a) => (a.id === id ? updated : a)));
      showToast(`Installed ${updated.name} successfully! ✨`);
    } catch (err: any) {
      const msg = typeof err === 'string' ? err : 'Installation failed';
      setFailedIds((prev) => ({ ...prev, [id]: msg }));
      showToast(`Installation error: ${msg}`, 'error');
    } finally {
      setInstallingId(null);
    }
  };

  const handleSelectAddon = async (slugOrId: string) => {
    setLoadingDetails(true);
    try {
      const details = await invoke<AddonDetails>('get_addon_details', { slugOrId });
      setSelectedDetails(details);
    } catch (err: any) {
      showToast(`Could not load addon details: ${err}`, 'error');
    } finally {
      setLoadingDetails(false);
    }
  };

  const handleInstallVersion = async (version: string, downloadUrl: string) => {
    if (!selectedDetails) return;
    if (!settings.wow_path || !settings.wow_path.trim()) {
      setIsSettingsOpen(true);
      return;
    }

    setInstallingId(selectedDetails.id);
    try {
      const installed = await invoke<Addon>('install_specific_version', {
        addonId: selectedDetails.id,
        version,
        downloadUrl,
      });

      setAddons((prev) => {
        const idx = prev.findIndex((a) => a.id === installed.id);
        if (idx !== -1) {
          const next = [...prev];
          next[idx] = installed;
          return next;
        }
        return [installed, ...prev];
      });

      showToast(`Installed ${selectedDetails.name} (${version})! 🎉`);
    } catch (err: any) {
      showToast(`Error installing version: ${err}`, 'error');
    } finally {
      setInstallingId(null);
    }
  };

  const handleQuickInstall = async (slug: string) => {
    if (!settings.wow_path || !settings.wow_path.trim()) {
      setIsSettingsOpen(true);
      return;
    }

    const normalizedId =
      slug.startsWith('github:') || slug.startsWith('tukui:') || slug.startsWith('wowi:')
        ? slug
        : `wago:${slug}`;
    setInstallingId(normalizedId);
    try {
      let added: Addon;
      if (slug.startsWith('github:')) {
        added = await invoke<Addon>('add_addon_from_github', { repo: slug.replace('github:', '') });
      } else if (slug.startsWith('tukui:')) {
        added = await invoke<Addon>('add_addon_from_tukui', { slug: slug.replace('tukui:', '') });
      } else if (slug.startsWith('wowi:')) {
        added = await invoke<Addon>('add_addon_from_wowi', { idOrUrl: slug.replace('wowi:', '') });
      } else {
        added = await invoke<Addon>('add_addon_from_wago', { slug });
      }
      const updated = await invoke<Addon>('install_or_update', {
        addonId: added.id,
        skipRefresh: true,
      });

      setAddons((prev) => {
        const exists = prev.some((a) => a.id === updated.id);
        if (exists) {
          return prev.map((a) => (a.id === updated.id ? updated : a));
        }
        return [updated, ...prev];
      });

      showToast(`Installed ${updated.name} successfully! ✨`);
    } catch (err: any) {
      showToast(`Quick install error: ${err}`, 'error');
    } finally {
      setInstallingId(null);
    }
  };

  const handleAddGithub = async (repo: string) => {
    if (!settings.wow_path || !settings.wow_path.trim()) {
      setIsSettingsOpen(true);
      return;
    }

    setInstallingId(`github:${repo}`);
    try {
      const added = await invoke<Addon>('add_addon_from_github', { repo });
      const installed = await invoke<Addon>('install_or_update', {
        addonId: added.id,
        skipRefresh: true,
      });

      setAddons((prev) => {
        const exists = prev.some((a) => a.id === installed.id);
        if (exists) {
          return prev.map((a) => (a.id === installed.id ? installed : a));
        }
        return [installed, ...prev];
      });

      showToast(`Installed ${installed.name} from GitHub! 🐙`);
    } catch (err: any) {
      showToast(`GitHub install error: ${err}`, 'error');
    } finally {
      setInstallingId(null);
    }
  };

  const handleUpdateAll = async () => {
    if (!settings.wow_path || !settings.wow_path.trim()) {
      setIsSettingsOpen(true);
      return;
    }

    const toUpdate = addons.filter(isAddonUpdatable);
    if (toUpdate.length === 0) return;

    await runBatchUpdateQueue(
      toUpdate.map((a) => a.id),
      'Update All'
    );
  };

  const handleBatchUpdate = async (ids: string[]) => {
    if (!settings.wow_path || !settings.wow_path.trim()) {
      setIsSettingsOpen(true);
      return;
    }
    await runBatchUpdateQueue(ids, 'Selected Updates');
  };

  const handleDelete = async (id: string) => {
    try {
      await invoke('delete_addon', { addonId: id });
      setAddons((prev) => prev.filter((a) => a.id !== id));
      showToast('Addon uninstalled from vault and game folder.');
    } catch (err: any) {
      showToast(`Delete error: ${err}`, 'error');
    }
  };

  const handleRematchSources = async () => {
    setRematching(true);
    try {
      const res = await invoke<RematchSummary>('rematch_addon_sources');
      setAddons(res.addons);
      const parts = [
        `Re-matched ${res.rematched} addon(s)`,
        `backfilled ${res.thumbnails_backfilled} thumbnail(s)`,
      ];
      if (res.still_unmatched > 0) {
        parts.push(`${res.still_unmatched} external/unmatched`);
      }
      showToast(`${parts.join(' • ')} ✨`);
    } catch (err: any) {
      showToast(`Re-match failed: ${err}`, 'error');
    } finally {
      setRematching(false);
    }
  };

  const handleAdoptAddon = async (addonId: string, managed: boolean) => {
    try {
      const updated = await invoke<Addon>('adopt_addon', { addonId, managed });
      setAddons((prev) => prev.map((a) => (a.id === updated.id ? updated : a)));
      showToast(
        managed
          ? `Adopted ${updated.name} into Managed addons.`
          : `Moved ${updated.name} to External / Unmanaged.`
      );
    } catch (err: any) {
      showToast(`Error updating managed state: ${err}`, 'error');
    }
  };

  const handleToggleHidden = async (addonId: string, hidden: boolean) => {
    try {
      const updated = await invoke<Addon>('toggle_addon_hidden', { addonId, hidden });
      setAddons((prev) => prev.map((a) => (a.id === updated.id ? updated : a)));
      showToast(hidden ? `Hidden ${updated.name}.` : `Restored ${updated.name}.`);
    } catch (err: any) {
      showToast(`Error updating visibility: ${err}`, 'error');
    }
  };

  const handleOpenFolder = async () => {
    if (!settings.wow_path || !settings.wow_path.trim()) {
      setIsSettingsOpen(true);
      return;
    }
    try {
      await invoke('open_addons_folder');
    } catch (err: any) {
      showToast(`Could not open folder: ${err}`, 'error');
    }
  };

  const managedCount = addons.filter(
    (a) => !a.hidden && a.managed !== false && a.source !== 'local'
  ).length;
  const updateCount = addons.filter(isAddonUpdatable).length;
  const viewMode = (settings.details_view_mode as 'full' | 'drawer') || 'full';
  const gameFlavor: GameFlavor = (settings.game_flavor as GameFlavor) || 'retail';

  return (
    <div className="min-h-screen bg-[#0d0f15] text-slate-100 flex flex-col font-sans select-none">
      {/* Toast Notification */}
      {notification && (
        <div
          className={`fixed bottom-6 right-6 z-50 bg-[#161922] border text-xs font-semibold px-4 py-3 rounded-xl shadow-2xl shadow-black/80 flex items-center gap-2 animate-in slide-in-from-bottom-3 duration-200 max-w-md ${
            notification.type === 'error'
              ? 'border-rose-500/50 text-rose-300'
              : 'border-amber-500/40 text-amber-300'
          }`}
        >
          {notification.type === 'error' ? (
            <AlertTriangle size={15} className="text-rose-400 shrink-0" />
          ) : (
            <Sparkles size={15} className="text-amber-400 shrink-0" />
          )}
          <span>{notification.msg}</span>
        </div>
      )}

      {/* Main Navbar */}
      <Navbar
        activeTab={activeTab}
        onTabChange={(tab) => {
          setSelectedDetails(null);
          setActiveTab(tab);
        }}
        settings={settings}
        totalInstalled={managedCount}
        updateCount={updateCount}
        checkingUpdates={checkingUpdates}
        updatingAll={updatingAll}
        scanningDisk={scanningDisk}
        rematching={rematching}
        hasAnyAddons={addons.length > 0}
        onCheckUpdates={handleCheckUpdates}
        onUpdateAll={handleUpdateAll}
        onScanDisk={handleScanDisk}
        onRematchSources={handleRematchSources}
        onOpenSettings={() => setIsSettingsOpen(true)}
        onOpenFolder={handleOpenFolder}
        onOpenSharePack={() => setIsSharePackOpen(true)}
        detectedFlavors={detectedFlavors}
        onGameFlavorChange={handleGameFlavorChange}
      />

      {/* Loading Details Overlay */}
      {loadingDetails && (
        <div className="fixed inset-0 z-50 bg-black/60 backdrop-blur-sm flex items-center justify-center">
          <div className="bg-[#161922] p-6 rounded-2xl border border-[#262c3d] flex items-center gap-3 text-sm text-slate-200 shadow-2xl">
            <Loader2 size={20} className="animate-spin text-amber-400" />
            Loading Addon Details & Version History...
          </div>
        </div>
      )}

      {/* App Update Available Notification Banner */}
      {appUpdate && (
        <div className="bg-gradient-to-r from-amber-500/20 via-purple-500/20 to-amber-500/20 border-b border-amber-500/30 px-6 py-2.5 flex items-center justify-between gap-4 animate-in slide-in-from-top-2 duration-300">
          <div className="flex items-center gap-2.5 text-xs text-amber-200">
            <Sparkles size={16} className="text-amber-400 shrink-0" />
            <div>
              <span>
                <strong>New App Version Available!</strong> (v{appUpdate.latest_version}) — You are currently on v{appUpdate.current_version}.
              </span>
              {updateAppError && (
                <div className="text-[11px] text-rose-400 mt-0.5">
                  Update Error: {updateAppError}
                </div>
              )}
            </div>
          </div>
          <div className="flex items-center gap-2 shrink-0">
            <button
              onClick={handleApplyAppUpdate}
              disabled={updatingApp}
              className="bg-amber-500 hover:bg-amber-400 disabled:opacity-50 text-slate-950 font-bold px-3.5 py-1.5 rounded-lg text-xs transition-colors flex items-center gap-1.5 shadow-md shadow-amber-500/20 cursor-pointer"
              title="Download and apply update directly without opening browser"
            >
              {updatingApp ? (
                <>
                  <Loader2 size={13} className="animate-spin text-slate-950" />
                  <span>Updating App...</span>
                </>
              ) : (
                <>
                  <Download size={13} />
                  <span>Update Now</span>
                </>
              )}
            </button>
            <button
              onClick={() => setAppUpdate(null)}
              disabled={updatingApp}
              className="text-slate-400 hover:text-white text-xs px-2 py-1 transition-colors disabled:opacity-50 cursor-pointer"
            >
              Dismiss
            </button>
          </div>
        </div>
      )}

      {/* Missing WoW Path Warning Banner */}
      {(!settings.wow_path || !settings.wow_path.trim()) && (
        <div className="bg-amber-500/10 border-b border-amber-500/20 px-6 py-2.5 flex items-center justify-between gap-4">
          <div className="flex items-center gap-2 text-xs text-amber-300">
            <AlertTriangle size={15} />
            <span>
              World of Warcraft directory is not configured yet. Configure it to enable 1-click installing and updates.
            </span>
          </div>
          <button
            onClick={() => setIsSettingsOpen(true)}
            className="text-xs bg-amber-500 hover:bg-amber-400 text-slate-950 font-bold px-3 py-1 rounded-lg transition-colors shrink-0"
          >
            Configure Now
          </button>
        </div>
      )}

      {/* Main Container */}
      <main className="flex-1 max-w-6xl w-full mx-auto p-6 flex flex-col">
        {/* Full Page Details View (if open in 'full' mode) */}
        {selectedDetails && viewMode === 'full' ? (
          <AddonDetailsView
            details={selectedDetails}
            installedAddon={addons.find(
              (a) =>
                a.id === selectedDetails.id ||
                (a.wago_slug && a.wago_slug === selectedDetails.id.replace(/^wago:/, ''))
            )}
            viewMode="full"
            gameFlavor={gameFlavor}
            onClose={() => setSelectedDetails(null)}
            onInstallVersion={handleInstallVersion}
            onUpdateAddonNow={handleInstallOrUpdate}
            onDeleteAddon={handleDelete}
            onRequestConfirm={(opts) => setConfirmState(opts)}
            installing={installingId === selectedDetails.id}
            showToast={showToast}
          />
        ) : (
          <>
            {activeTab === 'my-addons' ? (
              <AddonList
                addons={addons}
                gameFlavor={gameFlavor}
                installingId={installingId}
                queuedIds={queuedIds}
                failedIds={failedIds}
                onInstallOrUpdate={handleInstallOrUpdate}
                onBatchUpdate={handleBatchUpdate}
                onDelete={handleDelete}
                onOpenAddModal={() => setActiveTab('browse')}
                onSelectAddon={handleSelectAddon}
                onUpdateAddon={(updated) => {
                  setAddons((prev) =>
                    prev.map((a) => (a.id === updated.id ? updated : a))
                  );
                }}
                onAdoptAddon={handleAdoptAddon}
                onToggleHidden={handleToggleHidden}
                onUpdateAll={handleUpdateAll}
                updatingAll={updatingAll}
                autoUpdateEnabled={Boolean(settings.auto_update_addons)}
                onToggleAutoUpdate={handleToggleAutoUpdate}
                onRequestConfirm={(opts) => setConfirmState(opts)}
                showToast={showToast}
              />
            ) : (
              <BrowseView
                installedAddons={addons}
                browseState={browseState}
                onBrowseStateChange={setBrowseState}
                onSelectAddon={handleSelectAddon}
                onQuickInstall={handleQuickInstall}
                onAddGithub={handleAddGithub}
                installingId={installingId}
                showToast={showToast}
              />
            )}
          </>
        )}

        {/* Drawer Mode Details View (slides in from right if open in 'drawer' mode) */}
        {selectedDetails && viewMode === 'drawer' && (
          <AddonDetailsView
            details={selectedDetails}
            installedAddon={addons.find(
              (a) =>
                a.id === selectedDetails.id ||
                (a.wago_slug && a.wago_slug === selectedDetails.id.replace(/^wago:/, ''))
            )}
            viewMode="drawer"
            gameFlavor={gameFlavor}
            onClose={() => setSelectedDetails(null)}
            onInstallVersion={handleInstallVersion}
            onUpdateAddonNow={handleInstallOrUpdate}
            onDeleteAddon={handleDelete}
            onRequestConfirm={(opts) => setConfirmState(opts)}
            installing={installingId === selectedDetails.id}
            showToast={showToast}
          />
        )}
      </main>

      {/* Modals */}
      <SettingsModal
        isOpen={isSettingsOpen}
        onClose={() => setIsSettingsOpen(false)}
        settings={settings}
        detectedFlavors={detectedFlavors}
        onSave={handleSaveSettings}
      />

      <ScanImportModal
        isOpen={isScanModalOpen}
        onClose={() => setIsScanModalOpen(false)}
        scannedAddons={scannedAddons}
        loading={scanningDisk}
        onImport={handleImportScanned}
      />

      <SharePackModal
        isOpen={isSharePackOpen}
        onClose={() => setIsSharePackOpen(false)}
        installedAddons={addons}
        activeFlavor={gameFlavor}
        onAddonsUpdated={async () => {
          try {
            const refreshed = await invoke<Addon[]>('get_addons');
            setAddons(refreshed);
          } catch (e) {
            console.error(e);
          }
        }}
        showToast={showToast}
      />

      <ConfirmDialog
        isOpen={Boolean(confirmState)}
        title={confirmState?.title || ''}
        message={confirmState?.message || ''}
        confirmLabel={confirmState?.confirmLabel}
        danger={confirmState?.danger}
        onConfirm={() => {
          const fn = confirmState?.onConfirm;
          setConfirmState(null);
          if (fn) fn();
        }}
        onCancel={() => setConfirmState(null)}
      />
    </div>
  );
}

export default App;
