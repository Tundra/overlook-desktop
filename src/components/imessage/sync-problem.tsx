import { useAppStore } from '../../lib/store';

export function SyncProblem() {
  const sync = useAppStore((s) => s.bridge?.sync);
  if (!sync) return null;

  const problem =
    sync.error ??
    (sync.updateRequired
      ? 'This version of Overlook is out of date. Check for updates in Settings.'
      : undefined);
  if (!problem) return null;

  return (
    <p
      title={problem}
      className="shrink-0 truncate border-b border-neutral-200 bg-neutral-50 px-6 py-2 text-xs text-neutral-700"
    >
      {problem}
    </p>
  );
}
