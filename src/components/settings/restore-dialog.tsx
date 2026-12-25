import { useEffect, useState } from 'react';
import { Button, Dialog, Heading, Modal, ModalOverlay } from 'react-aria-components';

import { restoreData } from '../../lib/bridge';
import { buttonClass } from '../../lib/button-class';

interface RestoreDialogProps {
  isOpen: boolean;
  onOpenChange: (isOpen: boolean) => void;
  onRestored: () => Promise<void>;
}

export function RestoreDialog({ isOpen, onOpenChange, onRestored }: RestoreDialogProps) {
  const [isRestoring, setIsRestoring] = useState(false);
  const [error, setError] = useState<string>();

  useEffect(() => {
    if (isOpen) setError(undefined);
  }, [isOpen]);

  async function restore() {
    setIsRestoring(true);
    setError(undefined);
    try {
      if (await restoreData()) {
        await onRestored();
        onOpenChange(false);
      }
    } catch (err) {
      setError(String(err));
    } finally {
      setIsRestoring(false);
    }
  }

  return (
    <ModalOverlay
      isOpen={isOpen}
      onOpenChange={onOpenChange}
      isDismissable={!isRestoring}
      isKeyboardDismissDisabled={isRestoring}
      className="motion-overlay fixed inset-0 z-50 flex items-center justify-center bg-black/40 p-4"
    >
      <Modal className="motion-dialog w-full max-w-sm rounded-2xl border border-neutral-200 bg-white shadow-xl outline-none">
        <Dialog role="alertdialog" className="outline-none">
          <div className="space-y-2 px-5 pt-5 pb-4 text-sm text-neutral-500">
            <Heading slot="title" className="font-semibold text-neutral-900">
              Restore the message database?
            </Heading>
            <p>
              The backup replaces the message database on this Mac. Overlook then adds the messages
              that arrived since.
            </p>
            {error && (
              <p role="alert" className="text-xs text-red-600">
                {error}
              </p>
            )}
          </div>
          <div className="flex justify-end gap-2 border-t border-neutral-200 px-5 py-4">
            <Button
              onPress={() => onOpenChange(false)}
              isDisabled={isRestoring}
              className={buttonClass({ size: 'md' })}
            >
              Cancel
            </Button>
            <Button
              onPress={() => void restore()}
              isDisabled={isRestoring}
              className={buttonClass({ variant: 'primary', size: 'md' })}
            >
              {isRestoring ? 'Restoring…' : 'Choose a backup…'}
            </Button>
          </div>
        </Dialog>
      </Modal>
    </ModalOverlay>
  );
}
