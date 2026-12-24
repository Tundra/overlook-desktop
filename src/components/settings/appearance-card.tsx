import { IconDeviceDesktop, IconMoon, IconSun } from '@tabler/icons-react';
import { ToggleButton, ToggleButtonGroup } from 'react-aria-components';

import { useAppStore } from '../../lib/store';
import { isThemePreference, saveThemePreference } from '../../lib/theme';

const OPTIONS = [
  { id: 'system', label: 'System', icon: IconDeviceDesktop },
  { id: 'light', label: 'Light', icon: IconSun },
  { id: 'dark', label: 'Dark', icon: IconMoon },
] as const;

export function AppearanceCard() {
  const preference = useAppStore((s) => s.themePreference);
  const setPreference = useAppStore((s) => s.setThemePreference);

  return (
    <div className="flex items-center justify-between gap-4 rounded-xl border border-neutral-200 bg-white p-4">
      <h2 className="text-sm font-semibold text-neutral-900">Appearance</h2>
      <ToggleButtonGroup
        aria-label="Theme"
        selectionMode="single"
        disallowEmptySelection
        selectedKeys={[preference]}
        onSelectionChange={(keys) => {
          const [next] = keys;
          if (!isThemePreference(next)) return;
          setPreference(next);
          saveThemePreference(next);
        }}
        className="flex rounded-lg border border-neutral-200 bg-neutral-100 p-0.5"
      >
        {OPTIONS.map(({ id, label, icon: Icon }) => (
          <ToggleButton
            key={id}
            id={id}
            className="flex cursor-pointer items-center gap-1.5 rounded-md px-2.5 py-1 text-xs font-medium text-neutral-500 outline-none transition-colors hover:text-neutral-900 focus-visible:ring-2 focus-visible:ring-neutral-400 selected:bg-white selected:text-neutral-900 selected:shadow-sm dark:selected:bg-neutral-300"
          >
            <Icon size={14} stroke={2} />
            {label}
          </ToggleButton>
        ))}
      </ToggleButtonGroup>
    </div>
  );
}
