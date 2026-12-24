import { IconMessage, IconPlugConnected, IconSettings, IconUsers } from '@tabler/icons-react';
import type { SyncStatus } from '../../lib/bridge';
import { outlookEnabled } from '../../lib/features';
import { useAppStore } from '../../lib/store';
import type { PermissionStatus } from '../../types';
import { MicrosoftNavLink } from '../microsoft/microsoft-nav-link';
import { WorkspaceLabel } from '../ui/workspace-label';
import { AccountCard } from './account-card';
import { type NavIndicator, NavLink } from './nav-link';
import { SendFeedbackButton } from './send-feedback-button';

function imessageIndicator(sync: SyncStatus, permission?: PermissionStatus): NavIndicator {
  if (!permission) return { tone: 'checking', label: 'Checking Full Disk Access' };
  if (permission.state === 'denied') return { tone: 'warn', label: 'Full Disk Access required' };
  if (sync.state === 'error') return { tone: 'warn', label: sync.error ?? 'Sync error' };
  if (sync.updateRequired) return { tone: 'warn', label: 'Update required' };
  if (sync.state === 'syncing') return { tone: 'checking', label: 'Syncing' };
  return { tone: 'ok', label: 'Up to date' };
}

export function Sidebar() {
  const capabilities = useAppStore((s) => s.capabilities);
  const permission = useAppStore((s) => s.permission);
  const sync = useAppStore((s) => s.bridge?.sync);
  const aiPaused = useAppStore((s) => s.bridge?.aiPaused ?? false);

  return (
    <aside className="flex w-60 shrink-0 flex-col">
      <div className="shrink-0 px-3 pb-2">
        <WorkspaceLabel />
      </div>

      <nav data-tauri-drag-region className="min-h-0 flex-1 space-y-0.5 overflow-y-auto px-3">
        {capabilities?.imessage && <NavLink to="/people" label="People" icon={IconUsers} />}
        <NavLink
          to="/ai"
          label="AI Access"
          icon={IconPlugConnected}
          badge={aiPaused ? 'Paused' : undefined}
        />
        {capabilities?.imessage && (
          <NavLink
            to="/imessage"
            label="iMessage"
            icon={IconMessage}
            indicator={sync && imessageIndicator(sync, permission)}
          />
        )}
        {outlookEnabled && <MicrosoftNavLink />}
      </nav>

      <div className="shrink-0 px-3 py-3">
        <SendFeedbackButton />
      </div>

      <div className="mx-3 shrink-0 border-t border-neutral-200 py-3">
        <AccountCard />
        <div className="mt-1">
          <NavLink to="/settings" label="Settings" icon={IconSettings} />
        </div>
      </div>
    </aside>
  );
}
