import { Switch } from 'react-aria-components';

interface SettingSwitchProps {
  label: string;
  isSelected: boolean;
  isDisabled?: boolean;
  onChange: (selected: boolean) => void;
}

export function SettingSwitch({ label, isSelected, isDisabled, onChange }: SettingSwitchProps) {
  return (
    <Switch
      isSelected={isSelected}
      isDisabled={isDisabled}
      onChange={onChange}
      className="group flex items-center gap-2.5"
    >
      <div className="h-4.5 w-8 shrink-0 rounded-full bg-neutral-300 p-0.5 transition-colors group-selected:bg-primary group-disabled:opacity-50">
        <span className="block size-3.5 rounded-full bg-white shadow-sm dark:not-group-data-selected:bg-neutral-500 transition-transform group-selected:translate-x-3.5" />
      </div>
      <span className="text-sm text-neutral-700">{label}</span>
    </Switch>
  );
}
