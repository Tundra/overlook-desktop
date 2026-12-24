import type { PeopleError } from '../../lib/bridge';

function isPeopleError(error: unknown): error is PeopleError {
  return typeof error === 'object' && error !== null && 'kind' in error && 'message' in error;
}

export function peopleErrorMessage(error: unknown): string {
  if (isPeopleError(error)) {
    if (error.kind === 'revoked') return 'This Mac was signed out of Overlook. Sign in again.';
    return error.message;
  }
  return String(error);
}
