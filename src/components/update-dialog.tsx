import { useEffect, useState } from 'react';
import { Button, Dialog, Heading, Modal, ModalOverlay } from 'react-aria-components';

import { installUpdate } from '../lib/bridge';
import { buttonClass } from '../lib/button-class';
import { useAppStore } from '../lib/store';

/** Mounted once at the root: the menu bar opens it too, signed in or not. */
export function UpdateDialog() {
  const available = useAppStore((s) => s.availableVersion);
  const [version, setVersion] = useState(available);
  const [isInstalling, setIsInstalling] = useState(false);
  const [error, setError] = useState<string>();

  // Kept after closing, so the title does not change while the dialog fades out.
  useEffect(() => {
    if (!available) return;
    setVersion(available);
    setError(undefined);
  }, [available]);

  const close = () => useAppStore.getState().setAvailableVersion(undefined);

  async function install() {
    setIsInstalling(true);
    setError(undefined);
    try {
      await installUpdate();
    } catch (err) {
      setError(String(err));
      setIsInstalling(false);
    }
  }

  return (
    <ModalOverlay
      isOpen={available !== undefined}
      onOpenChange={(isOpen) => !isOpen && close()}
      isDismissable={!isInstalling}
      isKeyboardDismissDisabled={isInstalling}
      className="motion-overlay fixed inset-0 z-50 flex items-center justify-center bg-black/40 p-4"
    >
      <Modal className="motion-dialog w-full max-w-sm rounded-2xl border border-neutral-200 bg-white shadow-xl outline-none">
        <Dialog role="alertdialog" className="outline-none">
          <div className="space-y-2 px-5 pt-5 pb-4 text-sm text-neutral-500">
            <Heading slot="title" className="font-semibold text-neutral-900">
              Overlook {available ?? version} is available
            </Heading>
            <p>Overlook will close and reopen after the download.</p>
            {error && (
              <p role="alert" className="text-xs text-red-600">
                {error}
              </p>
            )}
          </div>
          <div className="flex justify-end gap-2 border-t border-neutral-200 px-5 py-4">
            <Button
              onPress={close}
              isDisabled={isInstalling}
              className={buttonClass({ size: 'md' })}
            >
              Later
            </Button>
            <Button
              autoFocus
              onPress={() => void install()}
              isDisabled={isInstalling}
              className={buttonClass({ variant: 'primary', size: 'md' })}
            >
              {isInstalling ? 'Downloading…' : 'Update'}
            </Button>
          </div>
        </Dialog>
      </Modal>
    </ModalOverlay>
  );
}
