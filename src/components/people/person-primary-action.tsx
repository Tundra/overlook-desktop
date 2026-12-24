import { IconExternalLink, IconPlus } from '@tabler/icons-react';
import { Button } from 'react-aria-components';

import type { PersonState } from '../../lib/bridge';
import { buttonClass } from '../../lib/button-class';

interface PersonPrimaryActionProps {
  state: PersonState;
  isPending: boolean;
  onAdd: () => void;
  onOpen: () => void;
}

export function PersonPrimaryAction({ state, isPending, onAdd, onOpen }: PersonPrimaryActionProps) {
  if (state === 'mac') {
    return (
      <Button onPress={onAdd} isDisabled={isPending} className={buttonClass()}>
        <IconPlus size={12} stroke={2} aria-hidden />
        {isPending ? 'Adding…' : 'Add to Overlook'}
      </Button>
    );
  }

  return (
    <Button onPress={onOpen} className={buttonClass()}>
      Open in Overlook
      <IconExternalLink size={12} stroke={1.75} aria-hidden />
    </Button>
  );
}
