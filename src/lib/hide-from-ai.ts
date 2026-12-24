import { Menu } from '@tauri-apps/api/menu';

import type { HiddenChat } from './bridge';

const names = new Intl.ListFormat('en', { type: 'conjunction' });

/** Names the hidden people behind it, if any. */
export function hiddenReason({ people }: HiddenChat): string {
  if (people.length === 0) return 'Hidden from AI';
  return `Hidden from AI because ${names.format(people)} ${people.length === 1 ? 'is' : 'are'} hidden`;
}

let lastMenu: Menu | undefined;

/** The native right-click menu of a conversation. */
export async function popUpHideMenu(
  hidden: HiddenChat | undefined,
  onToggle: () => void,
): Promise<void> {
  // Closing a menu drops its click handler, so each one is kept until the next opens.
  const previous = lastMenu;
  const reason = hidden?.people.length
    ? [{ id: crypto.randomUUID(), text: hiddenReason(hidden), enabled: false }]
    : [];
  const menu = await Menu.new({
    items: [
      ...reason,
      {
        id: crypto.randomUUID(),
        text: hidden?.hiddenChat ? 'Show to AI' : 'Hide from AI',
        action: onToggle,
      },
    ],
  });
  lastMenu = menu;
  await previous?.close();
  await menu.popup();
}
