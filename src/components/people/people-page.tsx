import { IconUsers } from '@tabler/icons-react';

import { formatCount } from '../../lib/format';
import { useAppStore } from '../../lib/store';
import { PageHeader } from '../shell/page-header';
import { PeopleList } from './people-list';
import { PeopleSearch } from './people-search';
import { usePeople } from './use-people';

export function PeoplePage() {
  const capabilities = useAppStore((s) => s.capabilities);
  const people = usePeople();

  if (capabilities && !capabilities.imessage) {
    return (
      <div className="flex h-full items-center justify-center">
        <p className="text-sm text-neutral-500">People come from iMessage, which needs macOS.</p>
      </div>
    );
  }

  return (
    <div className="flex h-full flex-col">
      <div className="shrink-0 border-b border-neutral-200 px-6 pt-6 pb-3">
        <PageHeader icon={IconUsers} iconClassName="text-sky-600" title="People">
          {!people.isLoading && (
            <p className="ml-auto text-xs text-neutral-400">
              {formatCount(people.total)} {people.total === 1 ? 'person' : 'people'}
            </p>
          )}
        </PageHeader>
        <p className="mb-3 text-sm text-neutral-600">
          Adding someone saves their contact card to Overlook. Their messages stay on your Mac
          unless you turn on the cloud copy. Group chats they are in are treated the same way.
        </p>
        <PeopleSearch value={people.search} onChange={people.setSearch} />
      </div>

      <PeopleList
        rows={people.rows}
        query={people.query}
        isLoading={people.isLoading}
        isLoadingMore={people.isLoadingMore}
        hasMore={people.rows.length < people.total}
        error={people.error}
        onLoadMore={() => void people.loadMore()}
        onChanged={() => void people.reload()}
      />
    </div>
  );
}
