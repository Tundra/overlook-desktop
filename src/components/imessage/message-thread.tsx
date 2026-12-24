import { useLayoutEffect, useRef } from 'react';
import { Button } from 'react-aria-components';

import type { HiddenChat } from '../../lib/bridge';
import { buttonClass } from '../../lib/button-class';
import { countOf, formatDayLabel, isSameDay } from '../../lib/format';
import { hiddenReason } from '../../lib/hide-from-ai';
import type { Conversation, Message } from '../../types';
import { ChatMenu } from '../chat-menu';
import { HiddenFromAiIcon } from '../hidden-from-ai-icon';
import { MessageBubble } from './message-bubble';
import { ThreadError } from './thread-error';

/** Within this many pixels of the end, new messages keep the view at the end. */
const BOTTOM_SLACK_PX = 40;

interface MessageThreadProps {
  conversation?: Conversation;
  hidden?: HiddenChat;
  messages: Message[];
  isLoading: boolean;
  isLoadingEarlier: boolean;
  hasMore: boolean;
  error?: string;
  onRetry: () => void;
  onLoadEarlier: () => void;
  onToggleHidden: () => void;
}

export function MessageThread({
  conversation,
  hidden,
  messages,
  isLoading,
  isLoadingEarlier,
  hasMore,
  error,
  onRetry,
  onLoadEarlier,
  onToggleHidden,
}: MessageThreadProps) {
  const scrollRef = useRef<HTMLDivElement>(null);
  // What the last layout showed, to keep the reader's place when older messages are prepended.
  const layout = useRef<{ firstGuid?: string; height: number }>({ height: 0 });
  const followNewest = useRef(true);

  const chatId = conversation?.chatId;

  // biome-ignore lint/correctness/useExhaustiveDependencies: each chat opens at its newest message
  useLayoutEffect(() => {
    followNewest.current = true;
  }, [chatId]);

  // Assigning scrollTop instead of scrollIntoView: the latter also scrolls ancestors.
  // biome-ignore lint/correctness/useExhaustiveDependencies: runs when the content changes height
  useLayoutEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    const firstGuid = messages[0]?.guid;
    const previous = layout.current;
    if (followNewest.current) {
      el.scrollTop = el.scrollHeight;
    } else if (
      firstGuid !== previous.firstGuid &&
      messages.some((message) => message.guid === previous.firstGuid)
    ) {
      el.scrollTop += el.scrollHeight - previous.height;
    }
    layout.current = { firstGuid, height: el.scrollHeight };
  }, [chatId, isLoading, isLoadingEarlier, error, messages]);

  function handleScroll() {
    const el = scrollRef.current;
    if (!el) return;
    followNewest.current = el.scrollHeight - el.scrollTop - el.clientHeight <= BOTTOM_SLACK_PX;
  }

  if (!conversation) {
    return (
      <section className="flex flex-1 items-center justify-center">
        <p className="text-sm text-neutral-500">Select a conversation to view its messages.</p>
      </section>
    );
  }

  return (
    <section className="flex min-w-0 flex-1 flex-col">
      <header className="flex shrink-0 items-center gap-3 border-b border-neutral-200 px-4 py-2.5">
        <div className="min-w-0 flex-1">
          <h2 className="flex items-center gap-1.5 text-sm font-semibold text-neutral-900">
            <span className="truncate">{conversation.displayName}</span>
          </h2>
          <p className="truncate text-xs text-neutral-500">
            {conversation.handleLabel !== conversation.displayName &&
              `${conversation.handleLabel} · `}
            {countOf(conversation.messageCount, 'message')}
            {conversation.isGroup &&
              ` · ${countOf(conversation.participants.length, 'participant')}`}
          </p>
          {hidden && (
            <p className="mt-0.5 flex items-center gap-1 text-xs text-neutral-500">
              <HiddenFromAiIcon />
              <span className="truncate">{hiddenReason(hidden)}</span>
            </p>
          )}
        </div>
        <ChatMenu
          hiddenFromAi={hidden?.hiddenChat ?? false}
          isDisabled={false}
          onToggleHidden={onToggleHidden}
        />
      </header>

      <div
        ref={scrollRef}
        onScroll={handleScroll}
        className="min-h-0 flex-1 overflow-y-auto px-4 py-3"
      >
        {isLoading ? (
          <p className="text-sm text-neutral-500">Loading messages…</p>
        ) : error && messages.length === 0 ? (
          <ThreadError message={error} onRetry={onRetry} />
        ) : messages.length === 0 ? (
          <p className="text-sm text-neutral-500">No messages.</p>
        ) : (
          <>
            {hasMore && (
              <div className="mb-3 flex flex-col items-center gap-1.5">
                <Button
                  onPress={onLoadEarlier}
                  isDisabled={isLoadingEarlier}
                  className={buttonClass()}
                >
                  {isLoadingEarlier ? 'Loading…' : 'Load earlier messages'}
                </Button>
                {error && (
                  <p role="alert" className="text-xs text-red-600">
                    Couldn't load earlier messages: {error}
                  </p>
                )}
              </div>
            )}

            <div className="flex flex-col gap-2">
              {messages.map((message, index) => {
                const previous = messages[index - 1];
                const startsNewDay =
                  !previous || !isSameDay(previous.deliveredAt, message.deliveredAt);
                const showSender =
                  startsNewDay ||
                  previous?.isFromMe !== message.isFromMe ||
                  previous?.senderHandle !== message.senderHandle;

                return (
                  <div key={message.guid} className="flex flex-col gap-2">
                    {startsNewDay && (
                      <div className="my-2 text-center text-xs text-neutral-400">
                        {formatDayLabel(message.deliveredAt)}
                      </div>
                    )}
                    <MessageBubble message={message} showSender={showSender} />
                  </div>
                );
              })}
            </div>
          </>
        )}
      </div>
    </section>
  );
}
