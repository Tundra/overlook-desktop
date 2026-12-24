import { type Icon, IconCloud, IconUserCheck } from '@tabler/icons-react';

import type { PersonState } from '../../lib/bridge';

type AddedState = Exclude<PersonState, 'mac'>;

const badges: Record<AddedState, { icon: Icon; label: string; className: string }> = {
  overlook: { icon: IconUserCheck, label: 'Added', className: 'bg-emerald-50 text-emerald-700' },
  cloud: { icon: IconCloud, label: 'Added + cloud copy', className: 'bg-sky-50 text-sky-700' },
};

export function StateBadge({ state }: { state: AddedState }) {
  const { icon: BadgeIcon, label, className } = badges[state];
  return (
    <span
      className={`inline-flex shrink-0 items-center gap-1 rounded-full px-2 py-0.5 text-[11px] font-medium ${className}`}
    >
      <BadgeIcon size={12} stroke={1.75} aria-hidden />
      {label}
    </span>
  );
}
