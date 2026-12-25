import { uninstallApp } from '../../lib/bridge';
import { useAppStore } from '../../lib/store';
import { LocalDataDialog } from './local-data-dialog';

/** Mounted once at the root: the menu bar opens it too, signed in or not. */
export function UninstallDialog() {
  const isOpen = useAppStore((s) => s.isUninstallOpen);
  const setIsOpen = useAppStore((s) => s.setUninstallOpen);

  return (
    <LocalDataDialog
      isOpen={isOpen}
      onOpenChange={setIsOpen}
      title="Uninstall Overlook?"
      confirmLabel="Uninstall"
      pendingLabel="Uninstalling…"
      onConfirm={uninstallApp}
    >
      <p>
        This signs you out, moves the app to the Trash and quits it. The message database and search
        model stay on this Mac unless you tick them, so installing Overlook again is quick. Tick
        both to leave nothing behind, including your settings.
      </p>
    </LocalDataDialog>
  );
}
