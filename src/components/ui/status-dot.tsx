export type StatusTone = 'ok' | 'warn' | 'checking';

const classByTone: Record<StatusTone, string> = {
  ok: 'bg-emerald-500',
  warn: 'bg-amber-400',
  checking: 'bg-neutral-400 motion-safe:animate-pulse',
};

export function StatusDot({ tone, label }: { tone: StatusTone; label: string }) {
  return (
    <span className="ml-auto flex shrink-0 items-center" title={label}>
      <span className={`h-2 w-2 rounded-full ${classByTone[tone]}`} />
      <span className="sr-only">{label}</span>
    </span>
  );
}
