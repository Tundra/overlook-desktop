import type { BridgeStatus } from '../../lib/bridge';
import { useAppStore } from '../../lib/store';

function describe({ cloudStorage, sync }: BridgeStatus): { dot: string; label: string } {
  if (sync.state === 'error') return { dot: 'bg-red-500', label: 'Sync problem' };
  if (sync.updateRequired) return { dot: 'bg-amber-400', label: 'Update required' };
  if (sync.state === 'syncing') {
    return {
      dot: 'bg-amber-400 motion-safe:animate-pulse',
      label: cloudStorage ? 'Syncing…' : 'Checking for messages…',
    };
  }
  return { dot: 'bg-emerald-500', label: sync.lastSyncAt ? 'Up to date' : 'Connected' };
}

export function SyncLabel() {
  const bridge = useAppStore((s) => s.bridge);
  if (!bridge) return null;
  const { dot, label } = describe(bridge);

  return (
    <span className="flex min-w-0 items-center gap-2 text-xs text-neutral-500">
      <span className={`size-2 shrink-0 rounded-full ${dot}`} />
      <span className="truncate">{label}</span>
    </span>
  );
}
