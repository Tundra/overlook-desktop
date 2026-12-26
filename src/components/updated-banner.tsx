import { IconCheck, IconX } from '@tabler/icons-react';
import { Button } from 'react-aria-components';

import { buttonClass } from '../lib/button-class';
import { useAppStore } from '../lib/store';

export function UpdatedBanner() {
  const version = useAppStore((s) => s.updatedVersion);

  if (!version) return null;

  return (
    <output className="flex shrink-0 items-center gap-2 rounded-xl border border-neutral-200 bg-neutral-100 px-3 py-1.5">
      <IconCheck size={14} stroke={2} className="shrink-0 text-green-600" />
      <span className="min-w-0 flex-1 truncate text-xs text-neutral-900">
        Updated to Overlook {version}
      </span>
      <Button
        onPress={() => useAppStore.getState().setUpdatedVersion(undefined)}
        aria-label="Dismiss"
        className={buttonClass({ variant: 'ghost', size: 'icon' })}
      >
        <IconX size={14} stroke={1.75} />
      </Button>
    </output>
  );
}
