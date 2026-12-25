import { getBridgeStatus, type LocalDataRemoval, signOut } from '../../lib/bridge';
import { useAppStore } from '../../lib/store';
import { LocalDataDialog } from './local-data-dialog';

interface SignOutDialogProps {
  isOpen: boolean;
  onOpenChange: (isOpen: boolean) => void;
}

export function SignOutDialog({ isOpen, onOpenChange }: SignOutDialogProps) {
  async function confirm(removal: LocalDataRemoval) {
    await signOut(removal);
    useAppStore.getState().setBridge(await getBridgeStatus());
  }

  return (
    <LocalDataDialog
      isOpen={isOpen}
      onOpenChange={onOpenChange}
      title="Sign out of Overlook?"
      confirmLabel="Sign out"
      pendingLabel="Signing out…"
      onConfirm={confirm}
    >
      <p>
        Your AI can't read this Mac until you sign in again. The message database and search model
        stay here unless you tick them, so signing in again is quick.
      </p>
    </LocalDataDialog>
  );
}
