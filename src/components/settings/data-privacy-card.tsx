import { useState } from 'react';

import { setCloudStorage } from '../../lib/bridge';
import { useAppStore } from '../../lib/store';
import { AccessError } from '../ui/access-error';
import { SettingSwitch } from '../ui/setting-switch';
import { TurnOffCloudCopyDialog } from './turn-off-cloud-copy-dialog';

export function DataPrivacyCard() {
  const paired = useAppStore((s) => s.bridge?.paired ?? false);
  const cloudStorage = useAppStore((s) => s.bridge?.cloudStorage ?? false);
  const [saving, setSaving] = useState(false);
  const [isConfirming, setIsConfirming] = useState(false);

  async function toggle(enabled: boolean) {
    setSaving(true);
    try {
      useAppStore.getState().setBridge(await setCloudStorage(enabled));
    } finally {
      setSaving(false);
    }
  }

  return (
    <div className="rounded-xl border border-neutral-200 bg-white p-4">
      <h2 className="text-sm font-semibold text-neutral-900">Data and privacy</h2>
      <p className="mt-2 text-sm text-neutral-500">
        Overlook's server passes answers from this Mac to your AI. It doesn't store them.
      </p>
      <div className="mt-3 border-t border-neutral-100 pt-3">
        <SettingSwitch
          label="Keep a cloud copy of messages with people you added"
          isSelected={cloudStorage}
          isDisabled={!paired || saving}
          onChange={(enabled) => (enabled ? void toggle(true) : setIsConfirming(true))}
        />
        <p className="mt-1.5 text-xs text-neutral-400">
          Lets your AI read these messages when this Mac is asleep or off.
        </p>
        <AccessError />
      </div>
      <TurnOffCloudCopyDialog
        isOpen={isConfirming}
        onOpenChange={setIsConfirming}
        onConfirm={() => void toggle(false)}
      />
    </div>
  );
}
