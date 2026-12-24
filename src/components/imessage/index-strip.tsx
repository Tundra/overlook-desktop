import { Link } from '@tanstack/react-router';

import {
  indexHeadline,
  indexPercent,
  isIndexComplete,
  SEARCH_INDEX_SETTINGS_ID,
} from '../../lib/index-status';
import { useAppStore } from '../../lib/store';

export function IndexStrip() {
  const status = useAppStore((s) => s.indexStatus);
  if (!status || status.chunks === 0 || isIndexComplete(status)) return null;

  const showsPassages = status.state !== 'downloading' && status.state !== 'unavailable';

  return (
    <div className="shrink-0 border-b border-neutral-200 bg-neutral-50 px-6 py-2">
      <div className="flex items-baseline justify-between gap-2">
        <p className="min-w-0 truncate text-xs text-neutral-600">{indexHeadline(status)}</p>
        {showsPassages && (
          <p className="shrink-0 text-xs tabular-nums text-neutral-400">
            {status.embedded.toLocaleString()} of {status.chunks.toLocaleString()} passages
          </p>
        )}
      </div>
      {status.state !== 'unavailable' && (
        <div className="mt-1.5 h-1 overflow-hidden rounded-full bg-neutral-200">
          <div
            className="h-full rounded-full bg-primary transition-[width]"
            style={{ width: `${indexPercent(status)}%` }}
          />
        </div>
      )}
      {status.slowReason === 'battery' && (
        <p className="mt-1.5 text-xs text-neutral-400">
          Runs slower on battery.{' '}
          <Link
            to="/settings"
            hash={SEARCH_INDEX_SETTINGS_ID}
            className="text-neutral-600 underline underline-offset-2 hover:text-neutral-900"
          >
            Pause on battery instead
          </Link>
        </p>
      )}
      {status.slowReason === 'warm' && (
        <p className="mt-1.5 text-xs text-neutral-400">Runs slower while your Mac is warm.</p>
      )}
      {status.error && <p className="mt-1.5 text-xs text-red-600">{status.error}</p>}
    </div>
  );
}
