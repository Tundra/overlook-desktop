import type { UnlistenFn } from '@tauri-apps/api/event';
import { useEffect } from 'react';

import { getPermissionStatus, onPermissionChange } from './api';
import {
  getBridgeStatus,
  getCapabilities,
  getIndexStatus,
  getUpdatedVersion,
  onAccountChange,
  onAiPaused,
  onCloudStorage,
  onIndexStatus,
  onSyncStatus,
  onUninstallRequested,
  onUpdateAvailable,
  onUpdateReady,
} from './bridge';
import { useAppStore } from './store';

/** Mounted once in the root route; all Tauri events feed the store from here. */
export function useTauriEvents() {
  useEffect(() => {
    let cancelled = false;
    const unlisteners: UnlistenFn[] = [];

    const track = (fn: UnlistenFn) => {
      if (cancelled) fn();
      else unlisteners.push(fn);
    };

    const refreshPermission = () => {
      void getPermissionStatus().then((status) => {
        if (!cancelled) useAppStore.getState().applyPermission(status);
      });
    };
    const refreshBridge = () => {
      void getBridgeStatus().then((status) => {
        if (!cancelled) useAppStore.getState().setBridge(status);
      });
    };

    refreshBridge();
    // Other tray-driven changes have no event; a focus refetch picks them up.
    window.addEventListener('focus', refreshBridge);
    void onSyncStatus((sync) => useAppStore.getState().applySyncStatus(sync)).then(track);
    void onAiPaused((paused) => useAppStore.getState().applyAiPaused(paused)).then(track);
    void onCloudStorage((on) => useAppStore.getState().applyCloudStorage(on)).then(track);
    void onUninstallRequested(() => useAppStore.getState().setUninstallOpen(true)).then(track);
    void onAccountChange((account) => useAppStore.getState().setAccount(account)).then(track);
    void onUpdateReady((version) => useAppStore.getState().setUpdateVersion(version)).then(track);
    void onUpdateAvailable((version) => useAppStore.getState().setAvailableVersion(version)).then(
      track,
    );
    void getUpdatedVersion().then((version) => {
      if (!cancelled) useAppStore.getState().setUpdatedVersion(version);
    });

    let unfocusPermission: (() => void) | undefined;
    void getCapabilities().then((capabilities) => {
      if (cancelled) return;
      useAppStore.getState().setCapabilities(capabilities);
      if (!capabilities.imessage) return;

      refreshPermission();
      void getIndexStatus().then((status) => {
        if (!cancelled) useAppStore.getState().setIndexStatus(status);
      });
      void onIndexStatus((status) => useAppStore.getState().setIndexStatus(status)).then(track);
      void onPermissionChange((status) => useAppStore.getState().applyPermission(status)).then(
        track,
      );
      window.addEventListener('focus', refreshPermission);
      unfocusPermission = () => window.removeEventListener('focus', refreshPermission);
    });

    return () => {
      cancelled = true;
      for (const fn of unlisteners) fn();
      window.removeEventListener('focus', refreshBridge);
      unfocusPermission?.();
    };
  }, []);
}
