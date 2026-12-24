import type { UIEvent } from 'react';

import type { Person } from '../../lib/bridge';
import { PersonRow } from './person-row';

/** Pixels from the bottom at which the next page starts loading. */
const LOAD_MORE_THRESHOLD = 600;

interface PeopleListProps {
  rows: Person[];
  query: string;
  isLoading: boolean;
  isLoadingMore: boolean;
  hasMore: boolean;
  error?: string;
  onLoadMore: () => void;
  onChanged: () => void;
}

export function PeopleList({
  rows,
  query,
  isLoading,
  isLoadingMore,
  hasMore,
  error,
  onLoadMore,
  onChanged,
}: PeopleListProps) {
  function handleScroll(event: UIEvent<HTMLDivElement>) {
    const el = event.currentTarget;
    if (hasMore && el.scrollHeight - el.scrollTop - el.clientHeight < LOAD_MORE_THRESHOLD) {
      onLoadMore();
    }
  }

  if (error && rows.length === 0) {
    return <p className="px-6 py-4 text-sm text-red-600">Couldn't read your chats: {error}</p>;
  }
  if (isLoading && rows.length === 0) {
    return <p className="px-6 py-4 text-sm text-neutral-500">Loading…</p>;
  }
  if (rows.length === 0) {
    return (
      <p className="px-6 py-4 text-sm text-neutral-500">
        {query
          ? `No people match “${query}”.`
          : 'No people yet. They appear once this Mac has indexed your messages.'}
      </p>
    );
  }

  return (
    <div onScroll={handleScroll} className="min-h-0 flex-1 overflow-y-auto">
      <ul>
        {rows.map((person) => (
          <PersonRow key={person.chatGuid} person={person} onChanged={onChanged} />
        ))}
      </ul>
      {isLoadingMore && <p className="px-6 py-3 text-xs text-neutral-400">Loading more…</p>}
      {error && <p className="px-6 py-3 text-xs text-red-600">{error}</p>}
    </div>
  );
}
