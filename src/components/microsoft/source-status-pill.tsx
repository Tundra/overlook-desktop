import type { SourceAccountStatus } from '../../lib/bridge';

const pills: Record<SourceAccountStatus, { label: string; className: string }> = {
  active: { label: 'Active', className: 'bg-emerald-50 text-emerald-700 border-emerald-200' },
  reauth_required: {
    label: 'Needs reconnect',
    className: 'bg-amber-50 text-amber-700 border-amber-200',
  },
  error: { label: 'Error', className: 'bg-red-50 text-red-700 border-red-200' },
  paused: { label: 'Paused', className: 'bg-neutral-100 text-neutral-600 border-neutral-200' },
};

export function SourceStatusPill({ status }: { status: SourceAccountStatus }) {
  const pill = pills[status];
  return (
    <span
      className={`inline-flex items-center rounded-full border px-2 py-0.5 text-[11px] font-medium ${pill.className}`}
    >
      {pill.label}
    </span>
  );
}
