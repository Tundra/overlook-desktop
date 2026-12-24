import { useEffect } from 'react';

import { getDbStatus } from '../../lib/api';
import { countOf } from '../../lib/format';
import { useAppStore } from '../../lib/store';
import { DetailRow } from './detail-row';

export function ImessageCard() {
  const hasIMessage = useAppStore((s) => s.capabilities?.imessage ?? false);
  const status = useAppStore((s) => s.chatDb.status);
  const lastSyncAt = useAppStore((s) => s.bridge?.sync.lastSyncAt);

  useEffect(() => {
    if (!hasIMessage) return;
    void getDbStatus().then((next) => useAppStore.getState().patchChatDb({ status: next }));
  }, [hasIMessage]);

  if (!hasIMessage) return null;

  return (
    <div className="rounded-xl border border-neutral-200 bg-white p-4">
      <h2 className="text-sm font-semibold text-neutral-900">iMessage</h2>
      <div className="mt-3 space-y-1.5">
        <DetailRow label="Database" value={status?.path} />
        {status?.accessible && (
          <DetailRow
            label="On this Mac"
            value={`${countOf(status.messageCount, 'message')} in ${countOf(status.chatCount, 'chat')}`}
          />
        )}
        <DetailRow
          label="Last checked"
          value={lastSyncAt ? new Date(lastSyncAt).toLocaleString() : undefined}
        />
      </div>
    </div>
  );
}
