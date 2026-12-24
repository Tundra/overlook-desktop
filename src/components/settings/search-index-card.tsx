import { indexHeadline, SEARCH_INDEX_SETTINGS_ID } from '../../lib/index-status';
import { useAppStore } from '../../lib/store';
import { PauseOnBatterySwitch } from './pause-on-battery-switch';

export function SearchIndexCard() {
  const hasIMessage = useAppStore((s) => s.capabilities?.imessage ?? false);
  const status = useAppStore((s) => s.indexStatus);
  if (!hasIMessage || !status) return null;

  return (
    <div
      id={SEARCH_INDEX_SETTINGS_ID}
      className="rounded-xl border border-neutral-200 bg-white p-4"
    >
      <h2 className="text-sm font-semibold text-neutral-900">Search index</h2>
      <p className="mt-2 text-sm text-neutral-500">
        A model on this Mac lets your AI find messages by meaning, not only by exact words. It runs
        in the background at low priority, newest messages first. Exact-word search works the whole
        time.
      </p>
      <div className="mt-3 flex items-baseline justify-between gap-2 border-t border-neutral-100 pt-3">
        <p className="text-sm text-neutral-700">{indexHeadline(status)}</p>
        {status.chunks > 0 && (
          <p className="shrink-0 text-xs tabular-nums text-neutral-400">
            {status.embedded.toLocaleString()} of {status.chunks.toLocaleString()} passages
          </p>
        )}
      </div>
      {status.error && <p className="mt-2 text-xs text-red-600">{status.error}</p>}
      <PauseOnBatterySwitch />
    </div>
  );
}
