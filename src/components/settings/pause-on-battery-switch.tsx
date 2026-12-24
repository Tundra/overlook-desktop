import { useState } from 'react';

import { setPauseIndexingOnBattery } from '../../lib/bridge';
import { useAppStore } from '../../lib/store';
import { SettingSwitch } from '../ui/setting-switch';

export function PauseOnBatterySwitch() {
  const paused = useAppStore((s) => s.bridge?.pauseIndexingOnBattery ?? false);
  const [saving, setSaving] = useState(false);

  async function toggle(enabled: boolean) {
    setSaving(true);
    try {
      useAppStore.getState().setBridge(await setPauseIndexingOnBattery(enabled));
    } finally {
      setSaving(false);
    }
  }

  return (
    <div className="mt-3 border-t border-neutral-100 pt-3">
      <SettingSwitch
        label="Pause indexing on battery"
        isSelected={paused}
        isDisabled={saving}
        onChange={(enabled) => void toggle(enabled)}
      />
      <p className="mt-1.5 text-xs text-neutral-400">
        Off by default. On battery, indexing runs at half speed. It always pauses in Low Power Mode.
      </p>
    </div>
  );
}
