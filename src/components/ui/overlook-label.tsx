import { OverlookMark } from './overlook-mark';

export function OverlookLabel() {
  return (
    <div className="flex min-w-0 items-center gap-2 rounded-lg px-2 py-1.5">
      <OverlookMark className="h-7 w-7 shrink-0 text-neutral-900" />
      <span className="truncate text-sm font-semibold tracking-tight">Overlook</span>
    </div>
  );
}
