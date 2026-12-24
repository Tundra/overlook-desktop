import { useAppStore } from '../../lib/store';

/** Shown under each switch that Overlook's server has to accept. */
export function AccessError() {
  const message = useAppStore((s) => s.bridge?.sync.accessError);
  if (!message) return null;

  return (
    <p role="alert" className="mt-1.5 text-xs text-amber-700">
      {message}
    </p>
  );
}
