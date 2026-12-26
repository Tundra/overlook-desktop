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
    />
  );
}
