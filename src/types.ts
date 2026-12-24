// Mirrors the serde-serialized structs in `src-tauri/src/chatdb/models.rs`.

export interface Conversation {
  chatId: number;
  guid: string;
  chatIdentifier: string;
  /** Group name, AddressBook contact name, or the formatted handle. */
  displayName: string;
  /** The participants' formatted handles, shown when a name resolved. */
  handleLabel: string;
  isGroup: boolean;
  participants: string[];
  messageCount: number;
  /** Unix milliseconds. */
  lastMessageAt: number;
  lastMessagePreview?: string;
  lastMessageFromMe: boolean;
}

export interface Message {
  rowId: number;
  guid: string;
  text?: string;
  isFromMe: boolean;
  sender: string;
  senderHandle?: string;
  /** Unix milliseconds. */
  deliveredAt: number;
  service?: string;
  hasAttachments: boolean;
  isAppMessage: boolean;
}

export interface DbStatus {
  path: string;
  accessible: boolean;
  messageCount: number;
  chatCount: number;
  error?: string;
}

/**
 * `granted`        — chat.db is readable.
 * `denied`         — macOS Full Disk Access is blocking us; onboarding required.
 * `databaseMissing`— access is fine, this Mac just has no chat.db.
 * `notRequired`    — CHAT_DB_PATH points at a fixture outside ~/Library/Messages.
 */
export type AccessState = 'granted' | 'denied' | 'databaseMissing' | 'notRequired';

export interface PermissionStatus {
  state: AccessState;
  dbPath: string;
  /** What must be added to the Full Disk Access list. */
  grantTarget: string;
  grantTargetName: string;
  /** False under `tauri dev`, where the grant is invalidated on every rebuild. */
  isBundled: boolean;
  /** True when Gatekeeper runs a temporary copy (launched from Downloads); FDA cannot stick. */
  isTranslocated: boolean;
  /** False under `tauri dev`, where relaunching would kill the Vite dev server. */
  canRestart: boolean;
  error?: string;
}
