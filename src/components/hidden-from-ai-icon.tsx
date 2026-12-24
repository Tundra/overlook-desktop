import { IconEyeOff } from '@tabler/icons-react';

export function HiddenFromAiIcon({ reason = 'Hidden from AI' }: { reason?: string }) {
  return (
    <span title={reason} className="shrink-0 text-neutral-400">
      <IconEyeOff size={14} stroke={1.75} aria-label={reason} />
    </span>
  );
}
