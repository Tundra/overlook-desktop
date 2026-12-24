import { IconDots, IconEye, IconEyeOff } from '@tabler/icons-react';
import { Button, Menu, MenuItem, MenuTrigger, Popover, Text } from 'react-aria-components';

import { buttonClass } from '../lib/button-class';

interface ChatMenuProps {
  hiddenFromAi: boolean;
  isDisabled: boolean;
  description?: string;
  onToggleHidden: () => void;
}

export function ChatMenu({ hiddenFromAi, isDisabled, description, onToggleHidden }: ChatMenuProps) {
  const label = hiddenFromAi ? 'Show to AI' : 'Hide from AI';
  const ItemIcon = hiddenFromAi ? IconEye : IconEyeOff;

  return (
    <MenuTrigger>
      <Button
        aria-label="More actions"
        isDisabled={isDisabled}
        className={buttonClass({ variant: 'ghost', size: 'icon' })}
      >
        <IconDots size={16} stroke={1.75} />
      </Button>
      <Popover
        placement="bottom end"
        className="motion-popover min-w-40 rounded-lg border border-neutral-200 bg-white p-1 shadow-lg outline-none"
      >
        <Menu onAction={onToggleHidden} className="outline-none">
          <MenuItem
            id="toggle-ai"
            textValue={label}
            className="flex cursor-pointer items-start gap-2 rounded-md px-2.5 py-1.5 text-sm text-neutral-700 outline-none focus:bg-neutral-100"
          >
            <ItemIcon size={16} stroke={1.75} aria-hidden className="mt-0.5 shrink-0" />
            <span className="flex flex-col">
              <Text slot="label">{label}</Text>
              {description && (
                <Text slot="description" className="text-xs text-neutral-500">
                  {description}
                </Text>
              )}
            </span>
          </MenuItem>
        </Menu>
      </Popover>
    </MenuTrigger>
  );
}
