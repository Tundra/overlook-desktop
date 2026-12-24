import { IconMessage } from '@tabler/icons-react';
import { createFileRoute } from '@tanstack/react-router';
import { Button } from 'react-aria-components';

import { ConversationList } from '../components/imessage/conversation-list';
import { DbError } from '../components/imessage/db-error';
import { IndexStrip } from '../components/imessage/index-strip';
import { MessageThread } from '../components/imessage/message-thread';
import { PermissionGate } from '../components/imessage/permission-gate';
import { SyncLabel } from '../components/imessage/sync-label';
import { SyncProblem } from '../components/imessage/sync-problem';
import { useChatDb } from '../components/imessage/use-chat-db';
import { useHiddenChats } from '../components/imessage/use-hidden-chats';
import { PageHeader } from '../components/shell/page-header';
import { getPermissionStatus } from '../lib/api';
import { syncNow } from '../lib/bridge';
import { buttonClass } from '../lib/button-class';
import { useAppStore } from '../lib/store';

export const Route = createFileRoute('/imessage')({ component: IMessagePage });

function recheckPermission() {
  void getPermissionStatus().then((status) => useAppStore.getState().applyPermission(status));
}

function refreshAndIndex(reload: () => Promise<void>) {
  void reload();
  void syncNow();
}

function IMessagePage() {
  const capabilities = useAppStore((s) => s.capabilities);
  const permission = useAppStore((s) => s.permission);
  const wasRevoked = useAppStore((s) => s.permissionWasRevoked);

  const enabled = permission !== undefined && permission.state !== 'denied';
  const chatDb = useChatDb(enabled);
  const hidden = useHiddenChats();
  const selected = chatDb.selectedConversation;
  const listError = chatDb.error && `Couldn't refresh your chats: ${chatDb.error}`;
  const notice = hidden.error ?? (chatDb.conversations.length > 0 ? listError : undefined);

  if (capabilities && !capabilities.imessage) {
    return (
      <div className="flex h-full items-center justify-center">
        <p className="text-sm text-neutral-500">iMessage is only available on macOS.</p>
      </div>
    );
  }

  if (!permission) {
    return (
      <div className="flex h-full items-center justify-center">
        <p className="text-sm text-neutral-500">Checking access…</p>
      </div>
    );
  }

  if (permission.state === 'denied') {
    return (
      <PermissionGate status={permission} wasRevoked={wasRevoked} onRecheck={recheckPermission} />
    );
  }

  return (
    <div className="flex h-full flex-col">
      <div className="shrink-0 border-b border-neutral-200 px-6 pt-6">
        <PageHeader icon={IconMessage} iconClassName="text-emerald-600" title="iMessage">
          <div className="ml-auto flex min-w-0 items-center gap-3">
            <SyncLabel />
            <Button
              onPress={() => refreshAndIndex(chatDb.load)}
              isDisabled={chatDb.isLoadingConversations}
              className={buttonClass()}
            >
              {chatDb.isLoadingConversations ? 'Refreshing…' : 'Refresh'}
            </Button>
          </div>
        </PageHeader>
      </div>

      <SyncProblem />
      <IndexStrip />

      {notice && (
        <p
          role="alert"
          className="shrink-0 border-b border-neutral-200 px-6 py-2 text-xs text-red-600"
        >
          {notice}
        </p>
      )}

      {chatDb.error && chatDb.conversations.length === 0 ? (
        <DbError message={chatDb.error} />
      ) : (
        <div className="flex min-h-0 flex-1">
          <ConversationList
            conversations={chatDb.conversations}
            hiddenChats={hidden.chats}
            onToggleHidden={(chatGuid) => void hidden.toggle(chatGuid)}
            selectedChatId={chatDb.selectedChatId}
            isLoading={chatDb.isLoadingConversations}
            onSelect={(chatId) => void chatDb.selectConversation(chatId)}
          />
          <MessageThread
            conversation={selected}
            hidden={selected && hidden.chats.get(selected.guid)}
            onToggleHidden={() => selected && void hidden.toggle(selected.guid)}
            messages={chatDb.messages}
            isLoading={chatDb.isLoadingMessages}
            isLoadingEarlier={chatDb.isLoadingEarlier}
            hasMore={chatDb.hasMore}
            error={chatDb.threadError}
            onRetry={() => selected && void chatDb.selectConversation(selected.chatId)}
            onLoadEarlier={() => void chatDb.loadEarlier()}
          />
        </div>
      )}
    </div>
  );
}
