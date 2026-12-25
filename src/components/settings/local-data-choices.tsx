import type { LocalDataRemoval, LocalDataStatus } from '../../lib/bridge';
import { countOf } from '../../lib/format';
import { megabytes } from '../../lib/index-status';
import { rebuildTime } from '../../lib/local-data';
import { Checkbox } from '../ui/checkbox';
import { BackUpButton } from './back-up-button';

interface LocalDataChoicesProps {
  status: LocalDataStatus;
  removal: LocalDataRemoval;
  isDisabled: boolean;
  onChange: (removal: LocalDataRemoval) => void;
  onBusyChange: (isBusy: boolean) => void;
}

/** What to delete from this Mac. Nothing is ticked at first. */
export function LocalDataChoices({
  status,
  removal,
  isDisabled,
  onChange,
  onBusyChange,
}: LocalDataChoicesProps) {
  const hasDatabase = status.messages !== 0;
  const hasModel = status.modelBytes > 0;

  return (
    <div className="space-y-3">
      <Checkbox
        isSelected={removal.deleteDatabase || !hasDatabase}
        isDisabled={isDisabled || !hasDatabase}
        onChange={(isTicked) => onChange({ ...removal, deleteDatabase: isTicked })}
      >
        <span className="block font-medium text-neutral-900">
          Also delete the message database
          {hasDatabase && ` (${megabytes(status.databaseBytes)})`}
        </span>
        <span className="block text-xs">
          {!hasDatabase
            ? 'Not on this Mac'
            : status.messages === null
              ? 'The searchable copy of your messages'
              : `The searchable copy of ${countOf(status.messages, 'message')}`}
        </span>
      </Checkbox>
      <Checkbox
        isSelected={removal.deleteModel || !hasModel}
        isDisabled={isDisabled || !hasModel}
        onChange={(isTicked) => onChange({ ...removal, deleteModel: isTicked })}
      >
        <span className="block font-medium text-neutral-900">
          Also delete the search model
          {hasModel && ` (${megabytes(status.modelBytes)})`}
        </span>
        <span className="block text-xs">
          {hasModel ? 'Downloaded again if you sign in again' : 'Not on this Mac'}
        </span>
      </Checkbox>

      {removal.deleteDatabase && (
        <div
          role="alert"
          className="space-y-2 rounded-lg border border-red-200 bg-red-50 p-3 text-red-700"
        >
          <p className="font-medium">You can't undo this.</p>
          <p>
            If you sign in again, Overlook has to rebuild the whole database. That takes{' '}
            {rebuildTime(status)}. Messages you've since deleted from Apple's Messages app can't be
            recovered. Your conversations in Messages aren't affected.
          </p>
          <BackUpButton
            label="Back up first…"
            isDisabled={isDisabled}
            onBusyChange={onBusyChange}
          />
        </div>
      )}
    </div>
  );
}
