import { Button, Dialog, Heading, Modal, ModalOverlay } from 'react-aria-components';

import { buttonClass } from '../../lib/button-class';

interface TurnOffCloudCopyDialogProps {
  isOpen: boolean;
  onOpenChange: (isOpen: boolean) => void;
  onConfirm: () => void;
}

export function TurnOffCloudCopyDialog({
  isOpen,
  onOpenChange,
  onConfirm,
}: TurnOffCloudCopyDialogProps) {
  return (
    <ModalOverlay
      isOpen={isOpen}
      onOpenChange={onOpenChange}
      isDismissable
      className="motion-overlay fixed inset-0 z-50 flex items-center justify-center bg-black/40 p-4"
    >
      <Modal className="motion-dialog w-full max-w-sm rounded-2xl border border-neutral-200 bg-white shadow-xl outline-none">
        <Dialog role="alertdialog" className="outline-none">
          <div className="space-y-2 px-5 pt-5 pb-4 text-sm text-neutral-500">
            <Heading slot="title" className="font-semibold text-neutral-900">
              Delete the cloud copy?
            </Heading>
            <p>
              Overlook deletes the messages it stores in the cloud. They stay on this Mac, but your
              AI can't read them while this Mac is asleep or off.
            </p>
          </div>
          <div className="flex justify-end gap-2 border-t border-neutral-200 px-5 py-4">
            <Button onPress={() => onOpenChange(false)} className={buttonClass({ size: 'md' })}>
              Cancel
            </Button>
            <Button
              onPress={() => {
                onOpenChange(false);
                onConfirm();
              }}
              className={buttonClass({ variant: 'danger', size: 'md' })}
            >
              Delete cloud copy
            </Button>
          </div>
        </Dialog>
      </Modal>
    </ModalOverlay>
  );
}
