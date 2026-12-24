import { useState } from 'react';

import { setAiPaused } from '../../lib/bridge';
import { useAppStore } from '../../lib/store';
import { AccessError } from '../ui/access-error';
import { SettingSwitch } from '../ui/setting-switch';

export function AiPauseSwitch() {
  const paused = useAppStore((s) => s.bridge?.aiPaused ?? false);
  const [saving, setSaving] = useState(false);

  async function toggle(next: boolean) {
    setSaving(true);
    try {
      useAppStore.getState().setBridge(await setAiPaused(next));
    } finally {
      setSaving(false);
    }
  }

  return (
    <div className="mt-3 border-t border-neutral-100 pt-3">
      <SettingSwitch
        label="Pause AI access"
        isSelected={paused}
        isDisabled={saving}
        onChange={(next) => void toggle(next)}
      />
      <p className="mt-1.5 text-xs text-neutral-400">
        While paused, your AI can read nothing from this Mac or from the cloud copy. Also in the
        menu bar.
      </p>
      <AccessError />
    </div>
  );
}
