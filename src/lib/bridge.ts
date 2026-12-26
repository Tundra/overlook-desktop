import { getVersion } from '@tauri-apps/api/app';
import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';

const SYNC_STATUS_EVENT = 'sync-status';
const UPDATE_READY_EVENT = 'update-ready';
const UPDATE_AVAILABLE_EVENT = 'update-available';
const ACCOUNT_EVENT = 'account-changed';
const INDEX_STATUS_EVENT = 'index-status';
const AI_ACTIVITY_EVENT = 'ai-activity';
const AI_PAUSED_EVENT = 'ai-paused';
const CLOUD_STORAGE_EVENT = 'cloud-storage';
const UNINSTALL_REQUESTED_EVENT = 'uninstall-requested';

export interface SyncStatus {
  state: 'idle' | 'syncing' | 'error' | 'unpaired' | '';
  lastSyncAt?: number;
  error?: string;
  updateRequired: boolean;
  revoked: boolean;
  /** Why Overlook's server has not taken this Mac's cloud storage, pause or hidden chats yet. */
  accessError?: string;
}

export interface Account {
  name: string;
  email: string;
}

export interface BridgeStatus {
  paired: boolean;
  serverUrl?: string;
  deviceId?: string;
  hostname?: string;
  account?: Account;
  /** Off by default: messages stay on this Mac unless the user opts in. */
  cloudStorage: boolean;
  /** Off by default: the search index keeps building while unplugged. */
  pauseIndexingOnBattery: boolean;
  /** While on, the device link stays closed and the AI cannot read this Mac. */
  aiPaused: boolean;
  aiVisibility: AiVisibility;
  /** False on a new install, which limits the AI to added people until the user picks. */
  aiVisibilityChosen: boolean;
  sync: SyncStatus;
}

/** `overlook_only`: only people the user added and the groups they are in. */
export type AiVisibility = 'all' | 'overlook_only';

/** One answered request from the server. Mirrors `ActivityEntry` in `src-tauri`. */
export interface AiActivityEntry {
  /** Unix milliseconds. */
  time: number;
  /** `people.updated`: the server changed who counts as added; `added`/`removed` are set. */
  method: string;
  query?: string;
  resultCount: number;
  added?: number;
  removed?: number;
}

export type IndexPauseReason = 'battery' | 'low_power' | 'thermal';

/** The on-device semantic search index. Mirrors `IndexStatus` in `src-tauri`. */
export interface IndexStatus {
  state: 'idle' | 'downloading' | 'indexing' | 'paused' | 'unavailable';
  /** Search passages in total, and how many the model has indexed. */
  chunks: number;
  embedded: number;
  downloadedBytes?: number;
  totalBytes?: number;
  pauseReason?: IndexPauseReason;
  /** Set while indexing runs below full speed. */
  slowReason?: 'battery' | 'warm';
  error?: string;
}

export interface Capabilities {
  os: 'macos' | 'windows' | 'linux';
  imessage: boolean;
  /** False in dev builds, which have no app to remove. */
  uninstall: boolean;
}

// The server's response shape for `GET /api/device/sources`.
export type SourceAccountStatus = 'active' | 'reauth_required' | 'error' | 'paused';

export type SourceStreamKind = 'mail' | 'chat';

export interface SourceStreamSummary {
  id: string;
  kind: SourceStreamKind;
  enabled: boolean;
  lastSyncedAt?: string;
  nextSyncAt: string;
  lastError?: string;
  conversationCount: number;
  messageCount: number;
}

export interface SourceAccountSummary {
  id: string;
  provider: 'microsoft';
  runner: 'server' | 'device';
  displayName?: string;
  email?: string;
  status: SourceAccountStatus;
  statusDetail?: string;
  createdAt: string;
  streams: SourceStreamSummary[];
}

export interface DeviceSourcesResponse {
  accounts: SourceAccountSummary[];
}

export function getDeviceSources(): Promise<DeviceSourcesResponse> {
  return invoke<DeviceSourcesResponse>('device_sources');
}

export function getCapabilities(): Promise<Capabilities> {
  return invoke<Capabilities>('capabilities');
}

export interface PairingInfo {
  userCode: string;
  verificationUri: string;
}

export function getBridgeStatus(): Promise<BridgeStatus> {
  return invoke<BridgeStatus>('bridge_status');
}

export function startPairing(serverUrl: string): Promise<PairingInfo> {
  return invoke<PairingInfo>('pairing_start', { serverUrl });
}

/** Resolves when the user approves (or the code expires) in the browser. */
export function waitForPairing(): Promise<BridgeStatus> {
  return invoke<BridgeStatus>('pairing_wait');
}

/** False when it is too late: the Mac is being registered and the sign-in completes. */
export function cancelPairing(): Promise<boolean> {
  return invoke<boolean>('pairing_cancel');
}

/** What the app keeps on this Mac. Mirrors `LocalDataReport` in `src-tauri`. */
export interface LocalDataStatus {
  /** `null` when the database is there but can't be read. */
  messages: number | null;
  databaseBytes: number;
  modelBytes: number;
  databasePath: string;
  modelPath: string;
}

export type LocalFile = 'database' | 'model';

export interface LocalDataRemoval {
  deleteDatabase: boolean;
  deleteModel: boolean;
}

export function getLocalDataStatus(): Promise<LocalDataStatus> {
  return invoke<LocalDataStatus>('local_data_status');
}

export function revealLocalData(file: LocalFile): Promise<void> {
  return invoke('reveal_local_data', { file });
}

/** Asks where to save. Resolves to the file's name, or `undefined` when cancelled. */
export function backUpData(): Promise<string | undefined> {
  return invoke<string | null>('back_up_data').then((name) => name ?? undefined);
}

/** Asks for a backup file. False when cancelled. */
export function restoreData(): Promise<boolean> {
  return invoke<boolean>('restore_data');
}

export function signOut(removal: LocalDataRemoval): Promise<void> {
  return invoke('sign_out', { ...removal });
}

/** Quits the app when done, so it only settles by rejecting. */
export function uninstallApp(removal: LocalDataRemoval): Promise<void> {
  return invoke('uninstall', { ...removal });
}

/** Fires when the user picks "Uninstall Overlook…" in the menu bar. */
export function onUninstallRequested(handler: () => void): Promise<UnlistenFn> {
  return listen(UNINSTALL_REQUESTED_EVENT, () => handler());
}

/** Fires when the account's own setting, or a delete on the web, moved the cloud copy switch. */
export function onCloudStorage(handler: (enabled: boolean) => void): Promise<UnlistenFn> {
  return listen<boolean>(CLOUD_STORAGE_EVENT, (event) => handler(event.payload));
}

export function setCloudStorage(enabled: boolean): Promise<BridgeStatus> {
  return invoke<BridgeStatus>('set_cloud_storage', { enabled });
}

export function setPauseIndexingOnBattery(enabled: boolean): Promise<BridgeStatus> {
  return invoke<BridgeStatus>('set_pause_indexing_on_battery', { enabled });
}

export function setAiPaused(paused: boolean): Promise<BridgeStatus> {
  return invoke<BridgeStatus>('set_ai_paused', { paused });
}

export function setAiVisibility(visibility: AiVisibility): Promise<BridgeStatus> {
  return invoke<BridgeStatus>('set_ai_visibility', { visibility });
}

/** Why a chat is hidden from AI. Mirrors `HiddenChat` in `src-tauri/src/people`. */
export interface HiddenChat {
  chatGuid: string;
  /** The user hid the chat itself. */
  hiddenChat: boolean;
  /** Names of the hidden people in it. */
  people: string[];
}

export function listHiddenChats(): Promise<HiddenChat[]> {
  return invoke<HiddenChat[]>('hidden_chats');
}

export function setChatHiddenFromAi(chatGuid: string, hidden: boolean): Promise<void> {
  return invoke('set_chat_hidden_from_ai', { chatGuid, hidden });
}

/** Hides someone added everywhere, and only the chat of anyone else. Rejects with a `PeopleError`. */
export function setPersonHiddenFromAi(chatGuid: string, hidden: boolean): Promise<void> {
  return invoke('set_person_hidden_from_ai', { chatGuid, hidden });
}

/** Newest first, at most 200. */
export function getAiActivity(): Promise<AiActivityEntry[]> {
  return invoke<AiActivityEntry[]>('get_ai_activity');
}

export function onAiActivity(handler: (entry: AiActivityEntry) => void): Promise<UnlistenFn> {
  return listen<AiActivityEntry>(AI_ACTIVITY_EVENT, (event) => handler(event.payload));
}

export function syncNow(): Promise<void> {
  return invoke('sync_now');
}

export function openUrl(url: string): Promise<void> {
  return invoke('open_url', { url });
}

export function getIndexStatus(): Promise<IndexStatus> {
  return invoke<IndexStatus>('index_status');
}

export function onIndexStatus(handler: (status: IndexStatus) => void): Promise<UnlistenFn> {
  return listen<IndexStatus>(INDEX_STATUS_EVENT, (event) => handler(event.payload));
}

export function onSyncStatus(handler: (status: SyncStatus) => void): Promise<UnlistenFn> {
  return listen<SyncStatus>(SYNC_STATUS_EVENT, (event) => handler(event.payload));
}

/** Fires on every pause or resume, including from the menu bar. */
export function onAiPaused(handler: (paused: boolean) => void): Promise<UnlistenFn> {
  return listen<boolean>(AI_PAUSED_EVENT, (event) => handler(event.payload));
}

/** Fires when the launch-time account backfill completes. */
export function onAccountChange(handler: (account: Account) => void): Promise<UnlistenFn> {
  return listen<Account>(ACCOUNT_EVENT, (event) => handler(event.payload));
}

/** `undefined` when autostart is unavailable (dev builds). */
export function getAutostart(): Promise<boolean | undefined> {
  return invoke<boolean | null>('autostart_status').then((enabled) => enabled ?? undefined);
}

export function setAutostart(enabled: boolean): Promise<void> {
  return invoke('set_autostart', { enabled });
}

export function restartApp(): Promise<void> {
  return invoke('restart_app');
}

/** Runs the tray update-check path, including its result dialogs. */
export function checkForUpdates(): Promise<void> {
  return invoke('check_for_updates');
}

/** Restarts the app when done, so it only settles by rejecting. */
export function installUpdate(): Promise<void> {
  return invoke('install_update');
}

/** The running version, if the user just restarted into it. */
export function getUpdatedVersion(): Promise<string | undefined> {
  return invoke<string | null>('updated_version').then((version) => version ?? undefined);
}

export function getAppVersion(): Promise<string> {
  return getVersion();
}

/** Fires when a check the user asked for finds an update. */
export function onUpdateAvailable(handler: (version: string) => void): Promise<UnlistenFn> {
  return listen<string>(UPDATE_AVAILABLE_EVENT, (event) => handler(event.payload));
}

/** Fires after an update is installed while the window is visible. */
export function onUpdateReady(handler: (version: string) => void): Promise<UnlistenFn> {
  return listen<string>(UPDATE_READY_EVENT, (event) => handler(event.payload));
}

/** Not added, added, added with a cloud copy. Mirrors `PersonState` in `src-tauri/src/people`. */
export type PersonState = 'mac' | 'overlook' | 'cloud';

export interface Person {
  chatGuid: string;
  name: string;
  handle?: string;
  lastMessageAt?: string;
  messageCount: number;
  state: PersonState;
  hiddenFromAi: boolean;
  /** Hidden as a person, so every chat they are in is hidden too. */
  personHidden: boolean;
}

export interface PeoplePage {
  rows: Person[];
  total: number;
}

/** The `action` of `POST /api/device/people/add`. */
export type AddAction =
  | { kind: 'auto' }
  | { kind: 'create' }
  | { kind: 'link'; connectionId: string };

export interface AddCandidate {
  connectionId: string;
  name: string;
}

export type AddResponse =
  | { status: 'added'; connectionId?: string; created: boolean }
  | { status: 'needs-choice'; candidates: AddCandidate[] };

export interface PeopleError {
  kind: 'not-paired' | 'offline' | 'revoked' | 'server' | 'local';
  message: string;
}

export function listPeople(params: {
  query?: string;
  limit: number;
  offset: number;
}): Promise<PeoplePage> {
  return invoke<PeoplePage>('list_people', params);
}

/** Rejects with a `PeopleError`. */
export function addPerson(chatGuid: string, action: AddAction): Promise<AddResponse> {
  return invoke<AddResponse>('add_person', { chatGuid, action });
}
