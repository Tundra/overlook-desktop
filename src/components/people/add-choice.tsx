import { Button } from 'react-aria-components';

import type { AddCandidate } from '../../lib/bridge';
import { buttonClass } from '../../lib/button-class';

interface AddChoiceProps {
  candidates: AddCandidate[];
  isPending: boolean;
  onLink: (connectionId: string) => void;
  onCreate: () => void;
  onCancel: () => void;
}

export function AddChoice({ candidates, isPending, onLink, onCreate, onCancel }: AddChoiceProps) {
  const only = candidates.length === 1 ? candidates[0] : undefined;

  const cancel = (
    <Button onPress={onCancel} isDisabled={isPending} className={buttonClass({ variant: 'ghost' })}>
      Cancel
    </Button>
  );

  if (only) {
    return (
      <div className="mt-2 flex flex-wrap items-center gap-2 text-xs text-neutral-700">
        <span>
          Is this <span className="font-medium text-neutral-900">{only.name}</span>?
        </span>
        <Button
          onPress={() => onLink(only.connectionId)}
          isDisabled={isPending}
          className={buttonClass({ variant: 'primary' })}
        >
          Link
        </Button>
        <Button onPress={onCreate} isDisabled={isPending} className={buttonClass()}>
          New contact
        </Button>
        {cancel}
      </div>
    );
  }

  return (
    <div className="mt-2 rounded-lg border border-neutral-200 bg-neutral-50 p-2 text-xs text-neutral-700">
      <p className="mb-1.5">Is this one of these contacts?</p>
      <ul className="space-y-1">
        {candidates.map((candidate) => (
          <li key={candidate.connectionId} className="flex items-center gap-2">
            <span className="min-w-0 flex-1 truncate font-medium text-neutral-900">
              {candidate.name}
            </span>
            <Button
              onPress={() => onLink(candidate.connectionId)}
              isDisabled={isPending}
              className={buttonClass()}
            >
              Link
            </Button>
          </li>
        ))}
      </ul>
      <div className="mt-2 flex items-center gap-2">
        <Button onPress={onCreate} isDisabled={isPending} className={buttonClass()}>
          New contact
        </Button>
        {cancel}
      </div>
    </div>
  );
}
