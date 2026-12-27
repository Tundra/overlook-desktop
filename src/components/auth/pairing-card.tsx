import { Button } from 'react-aria-components';

import { openUrl, type PairingInfo } from '../../lib/bridge';
import { buttonClass } from '../../lib/button-class';
import { CopyButton } from '../ui/copy-button';

export function PairingCard({ pairing, onCancel }: { pairing: PairingInfo; onCancel: () => void }) {
  const { host, pathname } = new URL(pairing.verificationUri);

  return (
    <div className="mt-6 rounded-xl border border-neutral-200 bg-white p-5">
      <p className="text-sm text-neutral-600">Approve this code in your browser</p>
      {/* inline-block: WebKit paints a block's selection out to its container's edges */}
      <p className="mt-2 inline-block font-mono text-2xl font-semibold tracking-widest text-neutral-900 select-all">
        {pairing.userCode}
      </p>
      <p className="mt-2 text-sm text-neutral-600">
        Page didn't open? Enter the code at{' '}
        <Button
          onPress={() => void openUrl(pairing.verificationUri)}
          className="cursor-pointer rounded-sm text-neutral-900 underline decoration-neutral-300 underline-offset-2 outline-none hover:decoration-neutral-900 focus-visible:ring-2 focus-visible:ring-neutral-400"
        >
          {host}
          {pathname}
        </Button>
      </p>
      <div className="mt-3 flex items-center justify-center gap-1">
        <CopyButton text={pairing.verificationUri} label="Copy link" />
        <Button onPress={onCancel} className={buttonClass({ variant: 'ghost' })}>
          Cancel
        </Button>
      </div>
    </div>
  );
}
