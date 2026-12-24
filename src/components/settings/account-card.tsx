import { useState } from 'react';
import { Button } from 'react-aria-components';

import { unpair } from '../../lib/bridge';
import { buttonClass } from '../../lib/button-class';
import { useAppStore } from '../../lib/store';
import { DetailRow } from './detail-row';

export function AccountCard() {
  const bridge = useAppStore((s) => s.bridge);
  const [signingOut, setSigningOut] = useState(false);

  async function signOut() {
    setSigningOut(true);
    try {
      useAppStore.getState().setBridge(await unpair());
    } finally {
      setSigningOut(false);
    }
  }

  return (
    <div className="rounded-xl border border-neutral-200 bg-white p-4">
      <h2 className="text-sm font-semibold text-neutral-900">Account</h2>
      <div className="mt-3 space-y-3">
        <div>
          <p className="text-sm font-medium text-neutral-900">{bridge?.account?.name ?? '—'}</p>
          <p className="text-xs text-neutral-500">{bridge?.account?.email ?? ''}</p>
        </div>
        <div className="space-y-1.5 border-t border-neutral-100 pt-3">
          <DetailRow label="Server" value={bridge?.serverUrl} />
          <DetailRow label="Hostname" value={bridge?.hostname} />
          <DetailRow label="Device ID" value={bridge?.deviceId} />
        </div>
        <div className="border-t border-neutral-100 pt-3">
          <Button
            onPress={() => void signOut()}
            isDisabled={signingOut}
            className={buttonClass({ className: 'hover:text-red-600' })}
          >
            {signingOut ? 'Signing out…' : 'Sign out'}
          </Button>
        </div>
      </div>
    </div>
  );
}
