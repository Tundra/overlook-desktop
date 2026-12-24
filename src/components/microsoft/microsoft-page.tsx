import { IconBrandWindows } from '@tabler/icons-react';

import { PageHeader } from '../shell/page-header';
import { ManageInBrowserButton } from './manage-in-browser-button';
import { SourceAccountCard } from './source-account-card';
import { useSources } from './use-sources';

function EmptyState() {
  return (
    <div className="rounded-xl border border-neutral-200 bg-white p-4">
      <p className="text-sm font-medium text-neutral-900">No Microsoft account connected</p>
      <p className="mt-1 text-xs text-neutral-500">
        Connect Outlook mail from the web app; it syncs on the server and shows up here.
      </p>
      <div className="mt-3">
        <ManageInBrowserButton />
      </div>
    </div>
  );
}

export function MicrosoftPage() {
  const { accounts, error } = useSources();

  return (
    <div className="h-full overflow-y-auto px-6 py-6">
      <div className="mx-auto w-full max-w-xl">
        <PageHeader icon={IconBrandWindows} iconClassName="text-sky-600" title="Microsoft" />
        <p className="mb-4 text-xs text-neutral-500">
          Outlook is in beta. As we improve it we may need to reset synced email, which you can sync
          again at any time. Your contacts and notes are never affected.
        </p>
        {error && <p className="mb-4 text-xs text-red-600">Couldn't load accounts: {error}</p>}
        {accounts === undefined ? (
          !error && <p className="text-sm text-neutral-500">Loading…</p>
        ) : accounts.length === 0 ? (
          <EmptyState />
        ) : (
          <div className="space-y-4">
            {accounts.map((account) => (
              <SourceAccountCard key={account.id} account={account} />
            ))}
          </div>
        )}
      </div>
    </div>
  );
}
