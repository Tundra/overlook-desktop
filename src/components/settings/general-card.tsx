import { useEffect, useState } from 'react';
import { Button } from 'react-aria-components';

import { checkForUpdates, getAppVersion, getAutostart, setAutostart } from '../../lib/bridge';
import { buttonClass } from '../../lib/button-class';
import { SettingSwitch } from '../ui/setting-switch';
import { SendFeedbackLink } from './send-feedback-link';

export function GeneralCard() {
  const [autostart, setAutostartState] = useState<boolean>();
  const [autostartAvailable, setAutostartAvailable] = useState(false);
  const [version, setVersion] = useState<string>();
  const [checking, setChecking] = useState(false);

  useEffect(() => {
    void getAutostart().then((enabled) => {
      setAutostartAvailable(enabled !== undefined);
      setAutostartState(enabled);
    });
    void getAppVersion().then(setVersion);
  }, []);

  async function toggle(enabled: boolean) {
    setAutostartState(enabled);
    try {
      await setAutostart(enabled);
    } catch {
      setAutostartState(!enabled);
    }
  }

  async function check() {
    setChecking(true);
    try {
      await checkForUpdates();
    } finally {
      setChecking(false);
    }
  }

  return (
    <div className="rounded-xl border border-neutral-200 bg-white p-4">
      <h2 className="text-sm font-semibold text-neutral-900">General</h2>
      <div className="mt-3 space-y-3">
        <div>
          <SettingSwitch
            label="Start at login"
            isSelected={autostart ?? false}
            isDisabled={!autostartAvailable}
            onChange={(enabled) => void toggle(enabled)}
          />
          {!autostartAvailable && (
            <p className="mt-1.5 text-xs text-neutral-400">
              Unavailable in dev builds — the launch entry would point at the temporary dev binary.
            </p>
          )}
        </div>
        <div className="flex items-center justify-between gap-2 border-t border-neutral-100 pt-3">
          <p className="text-sm text-neutral-700">
            Version <span className="text-neutral-500">{version ?? '…'}</span>
          </p>
          <Button onPress={() => void check()} isDisabled={checking} className={buttonClass()}>
            {checking ? 'Checking…' : 'Check for updates'}
          </Button>
        </div>
        <div className="border-t border-neutral-100 pt-3">
          <SendFeedbackLink version={version} />
        </div>
      </div>
    </div>
  );
}
