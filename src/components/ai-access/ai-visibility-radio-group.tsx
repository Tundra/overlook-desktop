import { Label, Radio, RadioGroup } from 'react-aria-components';

import type { AiVisibility } from '../../lib/bridge';

const OPTIONS: { value: AiVisibility; label: string }[] = [
  { value: 'all', label: 'All chats' },
  { value: 'overlook_only', label: 'Only people you added and their groups' },
];

interface AiVisibilityRadioGroupProps {
  value: AiVisibility;
  onChange: (visibility: AiVisibility) => void;
  isDisabled?: boolean;
  recommended?: AiVisibility;
  className?: string;
}

export function AiVisibilityRadioGroup({
  value,
  onChange,
  isDisabled,
  recommended,
  className,
}: AiVisibilityRadioGroupProps) {
  return (
    <RadioGroup
      value={value}
      isDisabled={isDisabled}
      onChange={(next) => onChange(next as AiVisibility)}
      className={className}
    >
      <Label className="text-sm text-neutral-700">Chats</Label>
      <div className="mt-2 flex flex-col gap-2">
        {OPTIONS.map((option) => (
          <Radio
            key={option.value}
            value={option.value}
            className="group flex cursor-pointer items-center gap-2.5 text-sm text-neutral-700 outline-none disabled:cursor-default disabled:opacity-50"
          >
            <span className="flex size-4 shrink-0 items-center justify-center rounded-full border border-neutral-300 transition-colors group-selected:border-primary group-focus-visible:ring-2 group-focus-visible:ring-neutral-400">
              <span className="size-2 rounded-full bg-primary opacity-0 transition-opacity group-selected:opacity-100" />
            </span>
            {option.label}
            {option.value === recommended && (
              <span className="text-xs text-neutral-500">Recommended</span>
            )}
          </Radio>
        ))}
      </div>
    </RadioGroup>
  );
}
