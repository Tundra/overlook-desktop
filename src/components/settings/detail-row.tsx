export function DetailRow({ label, value }: { label: string; value?: string }) {
  if (!value) return null;
  return (
    <div className="flex items-baseline justify-between gap-3">
      <span className="shrink-0 text-xs text-neutral-500">{label}</span>
      <span title={value} className="truncate font-mono text-xs text-neutral-700 select-all">
        {value}
      </span>
    </div>
  );
}
