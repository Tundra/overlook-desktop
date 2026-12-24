import { Button } from 'react-aria-components';

import { restartApp } from '../lib/bridge';
import { buttonClass } from '../lib/button-class';
import { useAppStore } from '../lib/store';

/** Shown after a background update installed while the window was open. */
export function UpdateBanner() {
  const version = useAppStore((s) => s.updateVersion);

  if (!version) return null;

  return (
    <div className="flex shrink-0 items-center gap-2 rounded-xl border border-neutral-200 bg-neutral-100 px-3 py-2">
      <span className="min-w-0 flex-1 truncate text-xs text-neutral-900">
        Version {version} is installed and ready
      </span>
      <Button onPress={() => void restartApp()} className={buttonClass({ variant: 'primary' })}>
        Restart now
      </Button>
    </div>
  );
}
