import type { IndexPauseReason, IndexStatus } from './bridge';

const PAUSE_REASONS: Record<IndexPauseReason, string> = {
  battery: 'Paused while on battery',
  low_power: 'Paused in Low Power Mode',
  thermal: 'Paused while your Mac cools down',
};

export function megabytes(bytes: number): string {
  return `${Math.round(bytes / 1_000_000)} MB`;
}

/** Anchor of the Search index card in settings. */
export const SEARCH_INDEX_SETTINGS_ID = 'search-index';

export function isIndexComplete(status: IndexStatus): boolean {
  return status.state === 'idle' && status.chunks > 0 && status.embedded >= status.chunks;
}

export function indexHeadline(status: IndexStatus): string {
  switch (status.state) {
    case 'downloading':
      return status.totalBytes
        ? `Downloading the search model: ${megabytes(status.downloadedBytes ?? 0)} of ${megabytes(status.totalBytes)}`
        : 'Downloading the search model';
    case 'indexing':
      return 'Indexing your messages';
    case 'paused':
      return status.pauseReason ? PAUSE_REASONS[status.pauseReason] : 'Paused';
    case 'unavailable':
      return 'Search by meaning is not available';
    default:
      return isIndexComplete(status) ? 'Up to date' : 'Waiting to index';
  }
}

/** 0–100: the model download while it runs, otherwise the share of passages indexed. */
export function indexPercent(status: IndexStatus): number {
  const [done, total] =
    status.state === 'downloading'
      ? [status.downloadedBytes ?? 0, status.totalBytes ?? 0]
      : [status.embedded, status.chunks];
  return total > 0 ? Math.min(100, Math.floor((done / total) * 100)) : 0;
}
