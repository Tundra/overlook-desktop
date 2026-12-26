import { useState } from 'react';
import { Button } from 'react-aria-components';

import { buttonClass } from '../../lib/button-class';
import { countOf } from '../../lib/format';
import { megabytes } from '../../lib/index-status';
import { useAppStore } from '../../lib/store';
import { BackUpButton } from './back-up-button';
import { LocalFileRow } from './local-file-row';
import { RestoreDialog } from './restore-dialog';
import { useLocalData } from './use-local-data';

export function LocalDataCard() {
  const capabilities = useAppStore((s) => s.capabilities);
  const { status, refresh } = useLocalData();
  const [isRestoring, setIsRestoring] = useState(false);
  if (!capabilities?.imessage || !status) return null;

  return (
    <div className="rounded-xl border border-neutral-200 bg-white p-4">
      <h2 className="text-sm font-semibold text-neutral-900">Local data</h2>
      <div className="mt-3 space-y-3">
        <LocalFileRow
          file="database"
          label="Message database"
          path={status.messages === 0 ? undefined : status.databasePath}
          size={
            status.messages === null
              ? megabytes(status.databaseBytes)
              : `${countOf(status.messages, 'message')}, ${megabytes(status.databaseBytes)}`
          }
        />
        <LocalFileRow
          file="model"
          label="Search model"
          path={status.modelBytes === 0 ? undefined : status.modelPath}
          size={megabytes(status.modelBytes)}
        />
      </div>
      <div className="mt-3 border-t border-neutral-100 pt-3">
        <div className="flex items-start gap-2">
          <BackUpButton label="Back up…" isDisabled={status.messages === 0} />
          <Button onPress={() => setIsRestoring(true)} className={buttonClass()}>
            Restore…
          </Button>
        </div>
        <p className="mt-1.5 text-xs text-neutral-400">
          Backups aren't encrypted. Anyone with the file can read your messages.
        </p>
      </div>
      <div className="mt-3 border-t border-neutral-100 pt-3">
        <Button
          onPress={() => useAppStore.getState().setUninstallOpen(true)}
          isDisabled={!capabilities.uninstall}
          className={buttonClass({ className: 'hover:text-red-600' })}
        >
          Uninstall Overlook…
        </Button>
        <p className="mt-1.5 text-xs text-neutral-400">
          {capabilities.uninstall
            ? 'Dragging the app to the Trash leaves this data behind.'
            : 'Unavailable in dev builds, which have no app to remove.'}
        </p>
      </div>
      <RestoreDialog isOpen={isRestoring} onOpenChange={setIsRestoring} onRestored={refresh} />
    </div>
  );
}
