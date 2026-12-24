import { useRef, useState } from 'react';
import { Button, Input } from 'react-aria-components';

import {
  cancelPairing,
  openUrl,
  type PairingInfo,
  startPairing,
  waitForPairing,
} from '../../lib/bridge';
import { buttonClass } from '../../lib/button-class';
import { useAppStore } from '../../lib/store';
import { CopyButton } from '../ui/copy-button';
import { OverlookMark } from '../ui/overlook-mark';

const DEFAULT_SERVER_URL = import.meta.env.BETTER_AUTH_URL ?? 'http://localhost:3002';

export function SignInScreen() {
  const revoked = useAppStore((s) => s.bridge?.sync.revoked ?? false);
  const storedServerUrl = useAppStore((s) => s.bridge?.serverUrl);

  const [serverUrl, setServerUrl] = useState(storedServerUrl ?? DEFAULT_SERVER_URL);
  const [showAdvanced, setShowAdvanced] = useState(false);
  const [pairing, setPairing] = useState<PairingInfo>();
  const [isStarting, setIsStarting] = useState(false);
  const [error, setError] = useState<string>();
  const attempt = useRef(0);

  async function signIn() {
    const current = ++attempt.current;
    setError(undefined);
    setIsStarting(true);
    try {
      setPairing(await startPairing(serverUrl));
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
    <div data-tauri-drag-region className="flex h-full items-center justify-center bg-neutral-50">
      <div className="w-full max-w-sm px-8 text-center">
        <OverlookMark className="mx-auto h-12 w-12 text-neutral-900" />
        <h1 className="mt-4 text-lg font-semibold tracking-tight text-neutral-900">
          Sign in to Overlook
        </h1>
        <p className="mt-1 text-sm text-neutral-500">
          {revoked
            ? 'This device was disconnected — sign in again to continue.'
            : 'Connect this Mac to your account to sync and access your data.'}
        </p>

        {pairing ? (
          <div className="mt-6 rounded-xl border border-neutral-200 bg-white p-4">
            <p className="text-sm text-neutral-600">Approve in your browser with code</p>
            <p className="mt-2 font-mono text-2xl font-semibold tracking-widest text-neutral-900">
              {pairing.userCode}
            </p>
            <div className="mt-3 flex items-center justify-center gap-1">
              <Button
                onPress={() => void openUrl(pairing.verificationUri)}
                className={buttonClass({ variant: 'ghost' })}
              >
                Reopen link
              </Button>
              <CopyButton text={pairing.verificationUri} label="Copy link" />
              <Button onPress={() => void cancel()} className={buttonClass({ variant: 'ghost' })}>
                Cancel
              </Button>
            </div>
          </div>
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

            <div className="mt-6">
              <Button
                onPress={() => setShowAdvanced((v) => !v)}
                className={buttonClass({ variant: 'ghost' })}
              >
                Advanced
              </Button>
              {showAdvanced && (
                <Input
                  value={serverUrl}
                  onChange={(e) => setServerUrl(e.target.value)}
                  aria-label="Server URL"
                  className="mt-2 w-full rounded-md border border-neutral-200 bg-white px-2 py-1.5 font-mono text-xs outline-none focus:ring-2 focus:ring-neutral-400"
                />
              )}
            </div>
          </div>
        )}
      </div>
    </div>
  );
}
