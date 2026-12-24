import { useCallback, useEffect, useRef, useState } from 'react';

import { listPeople, type Person } from '../../lib/bridge';
import { useAppStore } from '../../lib/store';

export const PEOPLE_PAGE_SIZE = 100;
const SEARCH_DEBOUNCE_MS = 200;

export function usePeople() {
  const lastSyncAt = useAppStore((s) => s.bridge?.sync.lastSyncAt);
  const [search, setSearch] = useState('');
  const [query, setQuery] = useState('');
  const [rows, setRows] = useState<Person[]>([]);
  const [total, setTotal] = useState(0);
  const [isLoading, setIsLoading] = useState(true);
  const [isLoadingMore, setIsLoadingMore] = useState(false);
  const [error, setError] = useState<string>();
  // Drops responses for a query the user has already typed past.
  const generation = useRef(0);
  const loaded = useRef(0);
  // Scroll events outrun the re-render that would expose `isLoadingMore`.
  const loadingMore = useRef(false);

  useEffect(() => {
    const timer = setTimeout(() => setQuery(search.trim()), SEARCH_DEBOUNCE_MS);
    return () => clearTimeout(timer);
  }, [search]);

  /** Re-reads every page already on screen, e.g. after an add changed badges. */
  const reload = useCallback(async () => {
    const current = ++generation.current;
    const pages = Math.max(1, Math.ceil(loaded.current / PEOPLE_PAGE_SIZE));
    try {
      const next: Person[] = [];
      let count = 0;
      for (let page = 0; page < pages; page++) {
        const result = await listPeople({
          query: query || undefined,
          limit: PEOPLE_PAGE_SIZE,
          offset: page * PEOPLE_PAGE_SIZE,
        });
        next.push(...result.rows);
        count = result.total;
        if (result.rows.length < PEOPLE_PAGE_SIZE) break;
      }
      if (current !== generation.current) return;
      loaded.current = next.length;
      setRows(next);
      setTotal(count);
      setError(undefined);
    } catch (err) {
      if (current === generation.current) setError(String(err));
    } finally {
      if (current === generation.current) setIsLoading(false);
    }
  }, [query]);

  useEffect(() => {
    loaded.current = 0;
    setIsLoading(true);
    void reload();
  }, [reload]);

  // Each sync pass re-ingests chat.db, which can add chats or change counts.
  const syncedAt = useRef(lastSyncAt);
  useEffect(() => {
    if (lastSyncAt === syncedAt.current) return;
    syncedAt.current = lastSyncAt;
    void reload();
  }, [lastSyncAt, reload]);

  const loadMore = useCallback(async () => {
    if (loadingMore.current || isLoading || rows.length >= total) return;
    const current = generation.current;
    loadingMore.current = true;
    setIsLoadingMore(true);
    try {
      const result = await listPeople({
        query: query || undefined,
        limit: PEOPLE_PAGE_SIZE,
        offset: rows.length,
      });
      if (current !== generation.current) return;
      const seen = new Set(rows.map((row) => row.chatGuid));
      const next = [...rows, ...result.rows.filter((row) => !seen.has(row.chatGuid))];
      loaded.current = next.length;
      setRows(next);
      setTotal(result.total);
    } catch (err) {
      if (current === generation.current) setError(String(err));
    } finally {
      loadingMore.current = false;
      setIsLoadingMore(false);
    }
  }, [isLoading, query, rows, total]);

  return {
    search,
    setSearch,
    query,
    rows,
    total,
    isLoading,
    isLoadingMore,
    error,
    reload,
    loadMore,
  };
}
