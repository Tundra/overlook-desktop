import type { UnlistenFn } from '@tauri-apps/api/event';
import { useEffect, useState } from 'react';

import { type AiActivityEntry, getAiActivity, onAiActivity } from '../../lib/bridge';

const MAX_ENTRIES = 200;

/** Oldest first; `undefined` until the saved log loads. */
export function useAiActivity() {
  const [entries, setEntries] = useState<AiActivityEntry[]>();

  useEffect(() => {
    let cancelled = false;
    let unlisten: UnlistenFn | undefined;

    void getAiActivity().then((saved) => {
      if (!cancelled) setEntries(saved.reverse());
    });
    void onAiActivity((entry) =>
      setEntries((current) => [...(current ?? []), entry].slice(-MAX_ENTRIES)),
    ).then((fn) => {
      if (cancelled) fn();
      else unlisten = fn;
    });

    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  return entries;
}
