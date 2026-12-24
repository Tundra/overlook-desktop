import { IconAlertTriangle, IconMail } from '@tabler/icons-react';

import type { SourceStreamKind, SourceStreamSummary } from '../../lib/bridge';
import { formatCount, formatDistanceToNow } from '../../lib/format';

const streamLabels: Record<SourceStreamKind, string> = {
  mail: 'Outlook mail',
  chat: 'Teams chats',
};

function stateLine(stream: SourceStreamSummary): string {
  if (!stream.enabled) return 'Paused';
  return stream.lastSyncedAt
    ? `Checked for replies ${formatDistanceToNow(stream.lastSyncedAt)}`
    : 'Waiting for the first check';
}

export function SourceStreamRow({ stream }: { stream: SourceStreamSummary }) {
  return (
    <li className="flex items-center gap-3 py-3">
      <IconMail size={16} className="shrink-0 text-neutral-400" stroke={1.5} />
      <div className="min-w-0 flex-1">
        <p className="text-sm text-neutral-900">{streamLabels[stream.kind]}</p>
        <p className="text-xs text-neutral-500">
          {stateLine(stream)}
          <span className="text-neutral-300"> · </span>
          {formatCount(stream.conversationCount)} threads in Overlook
          <span className="text-neutral-300"> · </span>
          {formatCount(stream.messageCount)} messages
        </p>
        {stream.lastError && (
          <p className="mt-0.5 flex items-center gap-1 text-xs text-red-600">
            <IconAlertTriangle size={12} className="shrink-0" />
            <span className="truncate">{stream.lastError}</span>
          </p>
        )}
      </div>
    </li>
  );
}
