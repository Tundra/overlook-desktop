import { useRef, useState } from 'react';
import { Button } from 'react-aria-components';

import { cancelPairing, type PairingInfo, startPairing, waitForPairing } from '../../lib/bridge';
import { buttonClass } from '../../lib/button-class';
import { useAppStore } from '../../lib/store';
import { OverlookMark } from '../ui/overlook-mark';
import { PairingCard } from './pairing-card';

const SERVER_URL = import.meta.env.BETTER_AUTH_URL ?? 'http://localhost:3002';

export function SignInScreen() {
  const revoked = useAppStore((s) => s.bridge?.sync.revoked ?? false);

  const [pairing, setPairing] = useState<PairingInfo>();
  const [isStarting, setIsStarting] = useState(false);
  const [error, setError] = useState<string>();
  const attempt = useRef(0);

  async function signIn() {
    const current = ++attempt.current;
    setError(undefined);
    setIsStarting(true);
    try {
      setPairing(await startPairing(SERVER_URL));
      setIsStarting(false);
      const status = await waitForPairing();
      useAppStore.getState().setBridge(status);
    } catch (err) {
      if (current === attempt.current) setError(String(err));
    } finally {
      if (current === attempt.current) {
        setIsStarting(false);
        setPairing(undefined);
      }
    }
  }

  async function cancel() {
    if (!(await cancelPairing())) return;
    attempt.current++;
    setPairing(undefined);
  }

  return (
    <div
      data-tauri-drag-region
      className="flex h-full items-center justify-center bg-neutral-50 select-none"
    >
      <div className="w-full max-w-sm px-8 text-center">
        <OverlookMark className="mx-auto h-12 w-12 text-neutral-900" />
        <h1 className="mt-4 text-lg font-semibold tracking-tight text-neutral-900">
          Sign in to Overlook
        </h1>
        {revoked && (
          <p className="mt-1 text-sm text-neutral-500">
            This Mac was disconnected. Sign in again to continue.
          </p>
        )}

        {pairing ? (
          <PairingCard pairing={pairing} onCancel={() => void cancel()} />
        ) : (
          <div className="mt-6">
            <Button
              onPress={() => void signIn()}
              isDisabled={isStarting}
              className={buttonClass({ variant: 'primary', size: 'md', className: 'w-full' })}
            >
              {isStarting ? 'Opening your browser…' : 'Sign in'}
            </Button>
            {error && <p className="mt-3 text-xs text-red-600">{error}</p>}
          </div>
        )}
      </div>
    </div>
  );
}
