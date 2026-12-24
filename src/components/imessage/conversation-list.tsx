import type { MouseEvent } from 'react';
import type { Key, Selection } from 'react-aria-components';
import { ListBox, ListBoxItem } from 'react-aria-components';

import type { HiddenChat } from '../../lib/bridge';
import { popUpHideMenu } from '../../lib/hide-from-ai';
import type { Conversation } from '../../types';
import { ConversationItem } from './conversation-item';

interface ConversationListProps {
  conversations: Conversation[];
  hiddenChats: ReadonlyMap<string, HiddenChat>;
  selectedChatId?: number;
  isLoading: boolean;
  onSelect: (chatId: number) => void;
  onToggleHidden: (chatGuid: string) => void;
}

export function ConversationList({
  conversations,
  hiddenChats,
  selectedChatId,
  isLoading,
  onSelect,
  onToggleHidden,
}: ConversationListProps) {
  function handleSelectionChange(keys: Selection) {
    if (keys === 'all') return;
    const [first] = [...keys] as Key[];
    if (typeof first === 'number') onSelect(first);
  }

  function openMenu(event: MouseEvent, chatGuid: string) {
    event.preventDefault();
    void popUpHideMenu(hiddenChats.get(chatGuid), () => onToggleHidden(chatGuid));
  }

  return (
    <aside className="flex w-80 shrink-0 flex-col border-r border-neutral-200 bg-neutral-50">
      <div className="shrink-0 border-b border-neutral-200 px-3 py-2">
        <h2 className="text-xs font-semibold uppercase tracking-wide text-neutral-500">
          Conversations
        </h2>
      </div>

      {isLoading && conversations.length === 0 ? (
        <p className="p-4 text-sm text-neutral-500">Loading…</p>
      ) : conversations.length === 0 ? (
        <p className="p-4 text-sm text-neutral-500">No conversations found.</p>
      ) : (
        <ListBox
          aria-label="Conversations"
          selectionMode="single"
          selectionBehavior="replace"
          selectedKeys={selectedChatId !== undefined ? [selectedChatId] : []}
          onSelectionChange={handleSelectionChange}
          items={conversations}
          dependencies={[hiddenChats, onToggleHidden]}
          className="min-h-0 flex-1 overflow-y-auto outline-none"
        >
          {(conversation) => (
            <ListBoxItem
              id={conversation.chatId}
              textValue={conversation.displayName}
              onContextMenu={(event) => openMenu(event, conversation.guid)}
              className="group cursor-pointer border-b border-neutral-200/60 outline-none transition-colors hover:bg-neutral-100 selected:bg-neutral-200 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-neutral-400"
            >
              <ConversationItem
                conversation={conversation}
                hidden={hiddenChats.get(conversation.guid)}
              />
            </ListBoxItem>
          )}
        </ListBox>
      )}
    </aside>
  );
}
