import { IconCheck } from '@tabler/icons-react';
import type { ReactNode } from 'react';
import { Checkbox as AriaCheckbox } from 'react-aria-components';

interface CheckboxProps {
  isSelected: boolean;
  isDisabled?: boolean;
  onChange: (isSelected: boolean) => void;
  children: ReactNode;
}

export function Checkbox({ isSelected, isDisabled, onChange, children }: CheckboxProps) {
  return (
    <AriaCheckbox
      isSelected={isSelected}
      isDisabled={isDisabled}
      onChange={onChange}
      className="group flex items-start gap-2.5 disabled:opacity-50"
    >
      <span className="mt-0.5 flex size-4 shrink-0 items-center justify-center rounded border border-neutral-300 bg-white text-on-primary group-focus-visible:ring-2 group-focus-visible:ring-neutral-400 group-selected:border-primary group-selected:bg-primary">
        {isSelected && <IconCheck size={12} stroke={3} />}
      </span>
      <span className="min-w-0">{children}</span>
    </AriaCheckbox>
  );
}
