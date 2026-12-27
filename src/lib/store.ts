import { create } from 'zustand';

import type { Conversation, DbStatus, Message, PermissionStatus } from '../types';
import type {
  Account,
  BridgeStatus,
  Capabilities,
  IndexStatus,
  SourceAccountSummary,
  SyncStatus,
} from './bridge';
import { loadThemePreference, type ThemePreference } from './theme';

/** Kept across route mounts so the iMessage page renders instantly on return. */
interface ChatDbCache {
  status?: DbStatus;
  conversations: Conversation[];
  selectedChatId?: number;
  messages: Message[];
  hasMore: boolean;
  threadError?: string;
}

/** `accounts` stays undefined until the first fetch lands; `error` keeps the last accounts on screen. */
interface SourcesCache {
  accounts?: SourceAccountSummary[];
  error?: string;
}

interface AppStore {
  themePreference: ThemePreference;
  capabilities?: Capabilities;
  bridge?: BridgeStatus;
  permission?: PermissionStatus;
  permissionWasRevoked: boolean;
  /** "Not now" on the full-screen access step; asked again at the next launch. */
  accessSkipped: boolean;
  /** Installed, and waiting for a restart. */
  updateVersion?: string;
  /** Found by a check the user asked for. */
  availableVersion?: string;
  /** The user just restarted into it. */
  updatedVersion?: string;
  indexStatus?: IndexStatus;
  isUninstallOpen: boolean;
  chatDb: ChatDbCache;
  sources: SourcesCache;
  setThemePreference: (preference: ThemePreference) => void;
  setCapabilities: (capabilities: Capabilities) => void;
  setBridge: (bridge: BridgeStatus) => void;
  setAccount: (account: Account) => void;
  applySyncStatus: (sync: SyncStatus) => void;
  applyAiPaused: (aiPaused: boolean) => void;
  applyCloudStorage: (cloudStorage: boolean) => void;
  applyPermission: (permission: PermissionStatus) => void;
  skipAccess: () => void;
  setUpdateVersion: (version: string) => void;
  setAvailableVersion: (version: string | undefined) => void;
  setUpdatedVersion: (version: string | undefined) => void;
  setIndexStatus: (status: IndexStatus) => void;
  setUninstallOpen: (isOpen: boolean) => void;
  patchChatDb: (patch: Partial<ChatDbCache>) => void;
  patchSources: (patch: Partial<SourcesCache>) => void;
}

export const useAppStore = create<AppStore>((set) => ({
  themePreference: loadThemePreference(),
  permissionWasRevoked: false,
  accessSkipped: false,
  isUninstallOpen: false,
  chatDb: { conversations: [], messages: [], hasMore: false },
  sources: {},
  setThemePreference: (themePreference) => set({ themePreference }),
  setCapabilities: (capabilities) => set({ capabilities }),
  setBridge: (bridge) => set((s) => ({ bridge, sources: bridge.paired ? s.sources : {} })),
  setAccount: (account) => set((s) => (s.bridge ? { bridge: { ...s.bridge, account } } : {})),
  applySyncStatus: (sync) => set((s) => (s.bridge ? { bridge: { ...s.bridge, sync } } : {})),
  applyAiPaused: (aiPaused) => set((s) => (s.bridge ? { bridge: { ...s.bridge, aiPaused } } : {})),
  applyCloudStorage: (cloudStorage) =>
    set((s) => (s.bridge ? { bridge: { ...s.bridge, cloudStorage } } : {})),
  applyPermission: (permission) =>
    set((s) => ({
      permission,
      permissionWasRevoked:
        permission.state === 'granted'
          ? false
          : s.permissionWasRevoked ||
            (s.permission?.state === 'granted' && permission.state === 'denied'),
    })),
  skipAccess: () => set({ accessSkipped: true }),
  setUpdateVersion: (version) => set({ updateVersion: version }),
  setAvailableVersion: (availableVersion) => set({ availableVersion }),
  setUpdatedVersion: (updatedVersion) => set({ updatedVersion }),
  setIndexStatus: (indexStatus) => set({ indexStatus }),
  setUninstallOpen: (isUninstallOpen) => set({ isUninstallOpen }),
  patchChatDb: (patch) => set((s) => ({ chatDb: { ...s.chatDb, ...patch } })),
  patchSources: (patch) => set((s) => ({ sources: { ...s.sources, ...patch } })),
}));
