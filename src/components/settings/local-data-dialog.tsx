import { type ReactNode, useEffect, useState } from 'react';
import { Button, Dialog, Heading, Modal, ModalOverlay } from 'react-aria-components';

import type { LocalDataRemoval } from '../../lib/bridge';
import { buttonClass } from '../../lib/button-class';
import { useAppStore } from '../../lib/store';
import { LocalDataChoices } from './local-data-choices';
import { useLocalData } from './use-local-data';

const NOTHING: LocalDataRemoval = { deleteDatabase: false, deleteModel: false };

interface LocalDataDialogProps {
  isOpen: boolean;
  onOpenChange: (isOpen: boolean) => void;
  title: string;
  children: ReactNode;
  confirmLabel: string;
  pendingLabel: string;
  onConfirm: (removal: LocalDataRemoval) => Promise<void>;
}

/** Confirms leaving Overlook on this Mac, and asks what to delete with it. */
export function LocalDataDialog({
  isOpen,
  onOpenChange,
  title,
  children,
  confirmLabel,
  pendingLabel,
  onConfirm,
}: LocalDataDialogProps) {
  const { status } = useLocalData(isOpen);
  const cloudStorage = useAppStore((s) => s.bridge?.cloudStorage ?? false);
  const [removal, setRemoval] = useState(NOTHING);
  const [isConfirming, setIsConfirming] = useState(false);
  const [isBackingUp, setIsBackingUp] = useState(false);
  const [error, setError] = useState<string>();
  const isBusy = isConfirming || isBackingUp;
  const deletes = removal.deleteDatabase || removal.deleteModel;

  useEffect(() => {
    if (!isOpen) return;
    setRemoval(NOTHING);
    setError(undefined);
  }, [isOpen]);

  async function confirm() {
    setIsConfirming(true);
    setError(undefined);
    try {
      await onConfirm(removal);
    } catch (err) {
      setError(String(err));
    } finally {
      setIsConfirming(false);
    }
  }

  return (
    <ModalOverlay
      isOpen={isOpen}
      onOpenChange={onOpenChange}
      isDismissable={!isBusy}
      isKeyboardDismissDisabled={isBusy}
      className="motion-overlay fixed inset-0 z-50 flex items-center justify-center bg-black/40 p-4"
    >
      <Modal className="motion-dialog w-full max-w-md rounded-2xl border border-neutral-200 bg-white shadow-xl outline-none">
        <Dialog role="alertdialog" className="outline-none">
          <div className="space-y-3 px-5 pt-5 pb-4 text-sm text-neutral-500">
            <Heading slot="title" className="font-semibold text-neutral-900">
              {title}
            </Heading>
            {children}
            {cloudStorage && (
              <p>
                Your cloud copy stays. You can delete it at any time in Settings on the Overlook
                website.
              </p>
            )}
            {status && (
              <LocalDataChoices
                status={status}
                removal={removal}
                isDisabled={isBusy}
                onChange={setRemoval}
                onBusyChange={setIsBackingUp}
              />
            )}
            {error && (
              <p role="alert" className="text-xs text-red-600">
                {error}
              </p>
            )}
          </div>
          <div className="flex justify-end gap-2 border-t border-neutral-200 px-5 py-4">
            <Button
              onPress={() => onOpenChange(false)}
              isDisabled={isBusy}
              className={buttonClass({ size: 'md' })}
            >
              Cancel
            </Button>
            <Button
              onPress={() => void confirm()}
              isDisabled={isBusy || !status}
              className={buttonClass({ variant: 'danger', size: 'md' })}
            >
              {isConfirming ? pendingLabel : deletes ? `${confirmLabel} and delete` : confirmLabel}
            </Button>
          </div>
        </Dialog>
      </Modal>
    </ModalOverlay>
  );
}
