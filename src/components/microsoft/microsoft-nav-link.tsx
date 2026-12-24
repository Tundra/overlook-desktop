import { IconBrandWindows } from '@tabler/icons-react';

import type { SourceAccountSummary } from '../../lib/bridge';
import { type NavIndicator, NavLink } from '../shell/nav-link';
import { useSources } from './use-sources';

function sourcesIndicator(accounts?: SourceAccountSummary[]): NavIndicator | undefined {
  if (!accounts || accounts.length === 0) return undefined;
  const streams = accounts.flatMap((a) => a.streams.filter((s) => s.enabled));
  if (accounts.some((a) => a.status === 'reauth_required' || a.status === 'error')) {
    return { tone: 'warn', label: 'Account needs attention' };
  }
  if (streams.some((s) => s.lastError !== undefined)) {
    return { tone: 'warn', label: 'Sync error' };
  }
  if (streams.some((s) => s.lastSyncedAt === undefined)) {
    return { tone: 'checking', label: 'Waiting for the first check' };
  }
  return { tone: 'ok', label: 'Microsoft syncing' };
}

export function MicrosoftNavLink() {
  const { accounts } = useSources();
  return (
    <NavLink
      to="/microsoft"
      label="Microsoft"
      icon={IconBrandWindows}
      beta
      indicator={sourcesIndicator(accounts)}
    />
  );
}
