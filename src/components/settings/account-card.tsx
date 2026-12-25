import { useState } from 'react';
import { Button } from 'react-aria-components';

import { buttonClass } from '../../lib/button-class';
import { useAppStore } from '../../lib/store';
import { DetailRow } from './detail-row';
import { SignOutDialog } from './sign-out-dialog';

export function AccountCard() {
  const bridge = useAppStore((s) => s.bridge);
  const [isConfirming, setIsConfirming] = useState(false);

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
            onPress={() => setIsConfirming(true)}
            className={buttonClass({ className: 'hover:text-red-600' })}
          >
            Sign out…
          </Button>
        </div>
      </div>
      <SignOutDialog isOpen={isConfirming} onOpenChange={setIsConfirming} />
    </div>
  );
}
