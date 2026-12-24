import { useCallback, useEffect, useRef, useState } from 'react';

import { getDbStatus, listConversations, listMessages, MESSAGE_PAGE_SIZE } from '../../lib/api';
import { useAppStore } from '../../lib/store';
import type { Message } from '../../types';

function hasCachedList() {
  const { status, conversations } = useAppStore.getState().chatDb;
  return status !== undefined && conversations.length > 0;
}

function isSelected(chatId: number) {
  return useAppStore.getState().chatDb.selectedChatId === chatId;
}

function isSelectedChatUnloaded() {
  const { selectedChatId, messages, threadError } = useAppStore.getState().chatDb;
  return selectedChatId !== undefined && messages.length === 0 && !threadError;
}

/** Adds what is new in `page` without changing how far back the thread reaches. */
function mergeNewest(current: Message[], page: Message[]) {
  const oldestInPage = page.findIndex((message) => message.guid === current[0]?.guid);
  if (oldestInPage >= 0) return { messages: page.slice(oldestInPage), cut: oldestInPage > 0 };
  const overlap = current.findIndex((message) => message.guid === page[0]?.guid);
  return overlap > 0
    ? { messages: [...current.slice(0, overlap), ...page], cut: false }
    : undefined;
}

export function useChatDb(enabled: boolean) {
  const cache = useAppStore((s) => s.chatDb);
  const patch = useAppStore((s) => s.patchChatDb);
  const lastSyncAt = useAppStore((s) => s.bridge?.sync.lastSyncAt);

  const [isLoadingConversations, setIsLoadingConversations] = useState(() => !hasCachedList());
  const [isLoadingMessages, setIsLoadingMessages] = useState(isSelectedChatUnloaded);
  const [isLoadingEarlier, setIsLoadingEarlier] = useState(false);
  const [error, setError] = useState<string>();
  const refreshing = useRef(false);

  /** Silent re-read of the list; the cached rows stay on screen meanwhile. */
  const refresh = useCallback(async () => {
    if (refreshing.current) return;
    refreshing.current = true;
    try {
      const conversations = await listConversations();
      const before = useAppStore.getState().chatDb;
      const previous = before.conversations.find((c) => c.chatId === before.selectedChatId);
      const current = conversations.find((c) => c.chatId === before.selectedChatId);
      if (previous && current && current.messageCount !== previous.messageCount) {
        const added = Math.max(0, current.messageCount - previous.messageCount);
        const limit = Math.max(before.messages.length + added, MESSAGE_PAGE_SIZE);
        const page = await listMessages(current.chatId, 0, limit);
        if (isSelected(current.chatId)) {
          const { messages, hasMore } = useAppStore.getState().chatDb;
          const merged = mergeNewest(messages, page);
          patch({
            messages: merged?.messages ?? page,
            hasMore: merged ? merged.cut || hasMore : page.length === limit,
            threadError: undefined,
          });
        }
      }
      // Last, so a failed message read is retried on the next sync.
      patch({ conversations });
      setError(undefined);
    } catch (err) {
      setError(String(err));
    } finally {
      refreshing.current = false;
    }
  }, [patch]);

  const load = useCallback(async () => {
    setIsLoadingConversations(true);
    setError(undefined);

    const status = await getDbStatus();
    patch({ status });

    if (!status.accessible) {
      setError(status.error ?? 'chat.db is not accessible.');
      setIsLoadingConversations(false);
      return;
    }

    await refresh();
    setIsLoadingConversations(false);
  }, [patch, refresh]);

  useEffect(() => {
    if (!enabled) return;
    void (hasCachedList() ? refresh() : load());
  }, [enabled, load, refresh]);

  // Each sync tick lands after new messages were read from chat.db.
  useEffect(() => {
    if (!enabled || lastSyncAt === undefined || !hasCachedList()) return;
    void refresh();
  }, [enabled, lastSyncAt, refresh]);

  const selectConversation = useCallback(
    async (chatId: number) => {
      patch({ selectedChatId: chatId, messages: [], threadError: undefined });
      setIsLoadingMessages(true);

      try {
        const page = await listMessages(chatId, 0);
        if (isSelected(chatId)) {
          patch({
            messages: page,
            hasMore: page.length === MESSAGE_PAGE_SIZE,
            threadError: undefined,
          });
        }
      } catch (err) {
        if (isSelected(chatId)) patch({ threadError: String(err) });
      } finally {
        if (isSelected(chatId)) setIsLoadingMessages(false);
      }
    },
    [patch],
  );

  // Leaving the page while a chat loads, or before it does, keeps the selection but not the messages.
  useEffect(() => {
    const { selectedChatId } = useAppStore.getState().chatDb;
    if (!enabled || selectedChatId === undefined) return;
    if (isSelectedChatUnloaded()) void selectConversation(selectedChatId);
    else setIsLoadingMessages(false);
  }, [enabled, selectConversation]);

  const loadEarlier = useCallback(async () => {
    const { selectedChatId, messages } = useAppStore.getState().chatDb;
    if (selectedChatId === undefined || isLoadingEarlier) return;

    setIsLoadingEarlier(true);
    patch({ threadError: undefined });
    try {
      const page = await listMessages(selectedChatId, messages.length);
      const current = useAppStore.getState().chatDb.messages;
      // The page only fits on top of the list it was requested for.
      if (!isSelected(selectedChatId) || current[0]?.guid !== messages[0]?.guid) return;
      const loaded = new Set(current.map((message) => message.guid));
      patch({
        messages: [...page.filter((message) => !loaded.has(message.guid)), ...current],
        hasMore: page.length === MESSAGE_PAGE_SIZE,
      });
    } catch (err) {
      if (isSelected(selectedChatId)) patch({ threadError: String(err) });
    } finally {
      setIsLoadingEarlier(false);
    }
  }, [patch, isLoadingEarlier]);

  const selectedConversation = cache.conversations.find((c) => c.chatId === cache.selectedChatId);

  return {
    status: cache.status,
    conversations: cache.conversations,
    selectedConversation,
    selectedChatId: cache.selectedChatId,
    messages: cache.messages,
    isLoadingConversations,
    isLoadingMessages,
    isLoadingEarlier,
    hasMore: cache.hasMore,
    error,
    threadError: cache.threadError,
    load,
    selectConversation,
    loadEarlier,
  };
}
