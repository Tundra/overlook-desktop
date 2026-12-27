import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';

import type { Conversation, DbStatus, Message, PermissionStatus } from '../types';

export const MESSAGE_PAGE_SIZE = 100;

/** Emitted by the Rust watcher on every Full Disk Access transition. */
const PERMISSION_EVENT = 'permission-changed';
const ACCESS_GUIDE_EVENT = 'access-guide';

export function getDbStatus(): Promise<DbStatus> {
  return invoke<DbStatus>('db_status');
}

export function getPermissionStatus(): Promise<PermissionStatus> {
  return invoke<PermissionStatus>('permission_status');
}

/** Subscribe to Full Disk Access changes. Resolves to the unsubscribe function. */
export function onPermissionChange(
  handler: (status: PermissionStatus) => void,
): Promise<UnlistenFn> {
  return listen<PermissionStatus>(PERMISSION_EVENT, (event) => handler(event.payload));
}

/** Resolves to whether the drag guide opened too; a dev build has no app to drag. */
export function openFullDiskAccessSettings(): Promise<boolean> {
  return invoke<boolean>('open_full_disk_access_settings');
}

export function closeAccessGuide(): Promise<void> {
  return invoke('close_access_guide');
}

export type AccessGuideStep = 'dropped' | 'refused' | 'closed';

export function onAccessGuide(handler: (step: AccessGuideStep) => void): Promise<UnlistenFn> {
  return listen<AccessGuideStep>(ACCESS_GUIDE_EVENT, (event) => handler(event.payload));
}

export function restartApp(): Promise<void> {
  return invoke('restart_app');
}

export function listConversations(limit = 200): Promise<Conversation[]> {
  return invoke<Conversation[]>('list_conversations', { limit });
}

export function listMessages(
  chatId: number,
  offset = 0,
  limit = MESSAGE_PAGE_SIZE,
): Promise<Message[]> {
  return invoke<Message[]>('list_messages', { chatId, limit, offset });
}
