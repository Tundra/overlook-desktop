import { formatTime, formatTimestamp } from '../../lib/format';
import type { Message } from '../../types';

interface MessageBubbleProps {
  message: Message;
  showSender: boolean;
}

export function MessageBubble({ message, showSender }: MessageBubbleProps) {
  const { isFromMe } = message;

  // No decodable text is normal for attachment-only and app/balloon payloads.
  // Label them rather than rendering an empty bubble, so a genuine decode
  // failure stays visible instead of blending in.
  const placeholder = message.isAppMessage
    ? 'App message'
    : message.hasAttachments
      ? 'Attachment'
      : 'No text content';

  return (
    <div className={`flex flex-col ${isFromMe ? 'items-end' : 'items-start'}`}>
      {showSender && !isFromMe && (
        <span className="mb-0.5 px-1 text-xs text-neutral-500">{message.sender}</span>
      )}

      <div
        className={`max-w-[75%] rounded-2xl px-3 py-2 text-sm ${
          isFromMe ? 'bg-blue-600 text-white' : 'bg-neutral-100 text-neutral-900'
        }`}
      >
        {message.text ? (
          <p className="whitespace-pre-wrap break-words">{message.text}</p>
        ) : (
          <p className={`italic ${isFromMe ? '' : 'text-neutral-500'}`}>{placeholder}</p>
        )}

        {message.text && message.hasAttachments && (
          <p className={`mt-1 text-xs ${isFromMe ? '' : 'text-neutral-500'}`}>+ attachment</p>
        )}
      </div>

      <span
        title={formatTimestamp(message.deliveredAt)}
        className="mt-0.5 px-1 text-[11px] text-neutral-400"
      >
        {formatTime(message.deliveredAt)}
      </span>
    </div>
  );
}
