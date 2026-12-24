import { useEffect, useLayoutEffect, useRef, useState } from 'react';

import type { AiActivityEntry } from '../../lib/bridge';
import { formatDistanceToNow } from '../../lib/format';
import { useAiActivity } from './use-ai-activity';

const REFRESH_MS = 30_000;
/** Within this many pixels of the end counts as reading the newest entry. */
const BOTTOM_SLACK_PX = 8;

const METHOD_LABELS: Record<string, string> = {
  'directory.list': 'Listed chats',
  'messages.range': 'Read messages',
  grep: 'Searched for exact words',
  retrieve: 'Searched messages',
};

function describe(entry: AiActivityEntry) {
  if (entry.method === 'people.updated') {
    return `People list updated: ${entry.added ?? 0} added, ${entry.removed ?? 0} removed`;
  }
  const action = METHOD_LABELS[entry.method] ?? entry.method;
  return entry.query ? `${action}: “${entry.query}”` : action;
}

function results(count: number) {
  return `${count.toLocaleString()} ${count === 1 ? 'result' : 'results'}`;
}

export function AiActivityList() {
  const entries = useAiActivity();
  const [, setNow] = useState(Date.now());
  const listRef = useRef<HTMLUListElement>(null);
  const followNewest = useRef(true);

  useLayoutEffect(() => {
    const list = listRef.current;
    if (list && entries && followNewest.current) list.scrollTop = list.scrollHeight;
  }, [entries]);

  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), REFRESH_MS);
    return () => window.clearInterval(timer);
  }, []);

  return (
    <div className="rounded-xl border border-neutral-200 bg-white p-4">
      <h2 className="text-sm font-semibold text-neutral-900">Recent AI access</h2>
      {entries && entries.length === 0 && (
        <p className="mt-1.5 text-xs text-neutral-400">
          Nothing yet. Each time your AI reads from this Mac, it shows up here.
        </p>
      )}
      {entries && entries.length > 0 && (
        <ul
          ref={listRef}
          onScroll={(event) => {
            const list = event.currentTarget;
            followNewest.current =
              list.scrollHeight - list.scrollTop - list.clientHeight <= BOTTOM_SLACK_PX;
          }}
          className="mt-2 max-h-64 divide-y divide-neutral-100 overflow-y-auto"
        >
          {entries.map((entry) => (
            <li
              key={`${entry.time}-${entry.method}-${entry.query}-${entry.resultCount}`}
              className="flex items-baseline justify-between gap-3 py-1.5"
            >
              <div className="min-w-0">
                <p className="truncate text-sm text-neutral-700">{describe(entry)}</p>
                {entry.method !== 'people.updated' && (
                  <p className="text-xs text-neutral-400">{results(entry.resultCount)}</p>
                )}
              </div>
              <time
                dateTime={new Date(entry.time).toISOString()}
                className="shrink-0 text-xs text-neutral-400"
              >
                {formatDistanceToNow(new Date(entry.time).toISOString())}
              </time>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
