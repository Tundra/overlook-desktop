import { IconUser } from '@tabler/icons-react';

import { useAppStore } from '../../lib/store';

export function AccountCard() {
  const account = useAppStore((s) => s.bridge?.account);
  const initials = (account?.name ?? '')
    .split(' ')
    .map((p) => p[0])
    .join('')
    .toUpperCase()
    .slice(0, 2);

  return (
    <div className="flex items-center gap-2.5 rounded-lg px-2 py-1.5">
      <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-full bg-neutral-900 text-xs font-bold text-white">
        {initials || <IconUser size={14} stroke={2} />}
      </div>
      <div className="min-w-0 flex-1">
        <p className="truncate text-sm font-medium text-neutral-900">
          {account?.name ?? 'Signed in'}
        </p>
        {account?.email && <p className="truncate text-xs text-neutral-500">{account.email}</p>}
      </div>
    </div>
  );
}
