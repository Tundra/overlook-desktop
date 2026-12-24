import type { HiddenChat } from '../../lib/bridge';
import { countOf, formatRelative } from '../../lib/format';
import { hiddenReason } from '../../lib/hide-from-ai';
import type { Conversation } from '../../types';
import { HiddenFromAiIcon } from '../hidden-from-ai-icon';

interface ConversationItemProps {
  conversation: Conversation;
  hidden?: HiddenChat;
}

export function ConversationItem({ conversation, hidden }: ConversationItemProps) {
  const preview = conversation.lastMessagePreview?.replace(/\s+/g, ' ').trim();

  return (
    <div className="flex flex-col gap-0.5 px-3 py-2.5">
      <div className="flex items-baseline gap-2">
        <span className="flex min-w-0 flex-1 items-center gap-1.5">
          <span className="truncate text-sm font-medium text-neutral-900">
            {conversation.displayName}
          </span>
          {hidden && <HiddenFromAiIcon reason={hiddenReason(hidden)} />}
        </span>
        <span className="shrink-0 text-xs text-neutral-400 group-selected:text-neutral-600">
          {formatRelative(conversation.lastMessageAt)}
        </span>
      </div>

      <p className="truncate text-xs text-neutral-500 group-selected:text-neutral-700">
        {preview ? (
          <>
            {conversation.lastMessageFromMe && (
              <span className="text-neutral-400 group-selected:text-neutral-600">You: </span>
            )}
            {preview}
          </>
        ) : (
          <span className="italic text-neutral-400 group-selected:text-neutral-600">
            No text content
          </span>
        )}
      </p>

      {conversation.isGroup && (
        <span className="text-[11px] text-neutral-400 group-selected:text-neutral-600">
          {countOf(conversation.participants.length, 'participant')}
        </span>
      )}
    </div>
  );
}
