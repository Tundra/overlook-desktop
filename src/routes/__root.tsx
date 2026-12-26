import { createRootRoute, Outlet } from '@tanstack/react-router';
import { useEffect } from 'react';

import { AiVisibilityOnboarding } from '../components/ai-access/ai-visibility-onboarding';
import { SignInScreen } from '../components/auth/sign-in-screen';
import { UninstallDialog } from '../components/settings/uninstall-dialog';
import { Sidebar } from '../components/shell/sidebar';
import { TitleBar } from '../components/shell/title-bar';
import { UpdateBanner } from '../components/update-banner';
import { UpdateDialog } from '../components/update-dialog';
import { UpdatedBanner } from '../components/updated-banner';
import { useAppStore } from '../lib/store';
import { followTheme } from '../lib/theme';
import { useTauriEvents } from '../lib/use-tauri-events';

export const Route = createRootRoute({ component: RootLayout });

function RootLayout() {
  useTauriEvents();
  const themePreference = useAppStore((s) => s.themePreference);

  useEffect(() => followTheme(themePreference), [themePreference]);

  return (
    <>
      <Screen />
      <UninstallDialog />
      <UpdateDialog />
    </>
  );
}

function Screen() {
  const bridge = useAppStore((s) => s.bridge);
  const capabilities = useAppStore((s) => s.capabilities);

  if (!bridge) return null;
  if (!bridge.paired || bridge.sync.revoked) return <SignInScreen />;
  if (!bridge.aiVisibilityChosen) {
    if (!capabilities) return null;
    if (capabilities.imessage) return <AiVisibilityOnboarding />;
  }

  return (
    <div className="flex h-full flex-col overflow-hidden bg-neutral-50">
      <TitleBar />
      <div className="flex min-h-0 flex-1">
        <Sidebar />
        <main className="flex min-w-0 flex-1 flex-col gap-2 pb-3 pr-3">
          <UpdatedBanner />
          <UpdateBanner />
          <div className="flex min-h-0 flex-1 flex-col overflow-hidden rounded-xl border border-neutral-200 bg-white">
            <Outlet />
          </div>
        </main>
      </div>
    </div>
  );
}
