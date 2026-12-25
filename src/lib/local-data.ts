import type { LocalDataStatus } from './bridge';

/** Slower than an M2 with the Mac in use, so the estimate errs on the long side. */
const PASSAGES_PER_SECOND = 5;

export function rebuildTime(status: LocalDataStatus): string {
  const minutes = Math.round(status.passages / PASSAGES_PER_SECOND / 60);
  if (minutes < 2) return 'a few minutes';
  if (minutes < 90) return `about ${minutes} minutes, or longer on battery`;
  return `about ${Math.round(minutes / 60)} hours, or longer on battery`;
}
