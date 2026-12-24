import { useEffect } from 'react';

import { getDeviceSources } from '../../lib/bridge';
import { useAppStore } from '../../lib/store';

const POLL_INTERVAL = 60_000;

let subscribers = 0;
let timer: ReturnType<typeof setInterval> | undefined;
let inFlight: Promise<void> | undefined;

export function refreshSources(): Promise<void> {
  if (inFlight) return inFlight;
  inFlight = getDeviceSources()
    .then(({ accounts }) => useAppStore.getState().patchSources({ accounts, error: undefined }))
    .catch((err: unknown) => useAppStore.getState().patchSources({ error: String(err) }))
    .finally(() => {
      inFlight = undefined;
    });
  return inFlight;
}

/** Shared poller: the sidebar dot and the Microsoft page both subscribe, one interval runs. */
export function useSources() {
  const sources = useAppStore((s) => s.sources);

  useEffect(() => {
    void refreshSources();
    subscribers += 1;
    timer ??= setInterval(() => void refreshSources(), POLL_INTERVAL);

    return () => {
      subscribers -= 1;
      if (subscribers === 0 && timer !== undefined) {
        clearInterval(timer);
        timer = undefined;
      }
    };
  }, []);

  return sources;
}
