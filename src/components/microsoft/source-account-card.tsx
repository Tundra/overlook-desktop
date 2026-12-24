import type { SourceAccountSummary } from '../../lib/bridge';
import { ManageInBrowserButton } from './manage-in-browser-button';
import { SourceStatusPill } from './source-status-pill';
import { SourceStreamRow } from './source-stream-row';

export function SourceAccountCard({ account }: { account: SourceAccountSummary }) {
  return (
    <div className="rounded-xl border border-neutral-200 bg-white p-4">
      <div className="flex items-start justify-between gap-3">
        <div className="min-w-0">
          <p className="truncate text-sm font-medium text-neutral-900">
            {account.displayName ?? account.email ?? 'Microsoft account'}
          </p>
          {account.email && <p className="truncate text-xs text-neutral-500">{account.email}</p>}
          {account.statusDetail && (
            <p className="mt-1 text-xs text-neutral-500">{account.statusDetail}</p>
          )}
        </div>
        <SourceStatusPill status={account.status} />
      </div>
      <ul className="mt-3 divide-y divide-neutral-100 border-t border-neutral-100">
        {account.streams.map((stream) => (
          <SourceStreamRow key={stream.id} stream={stream} />
        ))}
      </ul>
      <div className="border-t border-neutral-100 pt-3">
        <ManageInBrowserButton />
      </div>
    </div>
  );
}
