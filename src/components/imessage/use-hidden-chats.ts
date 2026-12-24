import { useCallback, useEffect, useState } from 'react';

import { type HiddenChat, listHiddenChats, setChatHiddenFromAi } from '../../lib/bridge';
import { useAppStore } from '../../lib/store';

export function useHiddenChats() {
  const lastSyncAt = useAppStore((s) => s.bridge?.sync.lastSyncAt);
  const [chats, setChats] = useState<ReadonlyMap<string, HiddenChat>>(new Map());
  const [error, setError] = useState<string>();

  const reload = useCallback(async () => {
    const list = await listHiddenChats();
    setChats(new Map(list.map((chat) => [chat.chatGuid, chat])));
  }, []);

  // biome-ignore lint/correctness/useExhaustiveDependencies: a sync can bring people hidden on the web
  useEffect(() => {
    reload().catch((err) => setError(String(err)));
  }, [reload, lastSyncAt]);

  const toggle = useCallback(
    async (chatGuid: string) => {
      setError(undefined);
      try {
        await setChatHiddenFromAi(chatGuid, !chats.get(chatGuid)?.hiddenChat);
        await reload();
      } catch (err) {
        setError(String(err));
      }
    },
    [chats, reload],
  );

  return { chats, toggle, error };
}
