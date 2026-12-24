import { type ReactNode, useState } from 'react';
import { Button } from 'react-aria-components';

import { openFullDiskAccessSettings, restartApp, revealAppInFinder } from '../../lib/api';
import { buttonClass } from '../../lib/button-class';
import type { PermissionStatus } from '../../types';

interface PermissionGateProps {
  status: PermissionStatus;
  /** True when access was granted earlier in this session and then turned off. */
  wasRevoked: boolean;
  onRecheck: () => void;
}

const PRIMARY_BUTTON = buttonClass({ variant: 'primary', size: 'md' });
const SECONDARY_BUTTON = buttonClass({ size: 'md' });

/**
 * Full-window onboarding for macOS Full Disk Access.
 *
 * There is no API to request Full Disk Access — macOS never prompts for it — so
 * the best an app can do is take the user to the exact pane, tell them precisely
 * what to switch on, and notice the moment it happens. This screen doubles as
 * the revocation alert: `wasRevoked` only changes the framing, since the fix is
 * identical either way.
 */
export function PermissionGate({ status, wasRevoked, onRecheck }: PermissionGateProps) {
  const [actionError, setActionError] = useState<string>();

  function run(action: () => Promise<void>) {
    setActionError(undefined);
    action().catch((err) => setActionError(String(err)));
  }

  // Granting FDA to a translocated copy is futile, so don't show those steps.
  if (status.isTranslocated) {
    return (
      <div className="flex h-full items-center-safe justify-center overflow-y-auto bg-neutral-50 p-8">
        <div className="w-full max-w-xl rounded-xl border border-neutral-200 bg-white p-6 shadow-sm">
          <h1 className="text-base font-semibold text-neutral-900">
            Move this app to Applications first
          </h1>
          <p className="mt-1.5 text-sm leading-relaxed text-neutral-600">
            macOS is running a <strong className="font-medium">temporary copy</strong> of this app
            because it was opened straight from the download. Full Disk Access can never reach a
            temporary copy, so granting it now would have no effect.
          </p>
          <ol className="mt-5 flex flex-col gap-3 text-sm text-neutral-700">
            <Step number={1}>
              Quit this app (<strong className="font-medium">⌘Q</strong>).
            </Step>
            <Step number={2}>
              In Finder, drag <strong className="font-medium">{status.grantTargetName}</strong> from
              where you downloaded it into <strong className="font-medium">Applications</strong>.
            </Step>
            <Step number={3}>Reopen it from Applications — this screen won't come back.</Step>
          </ol>
          <p className="mt-5 break-all border-t border-neutral-200 pt-4 font-mono text-[11px] leading-relaxed text-neutral-400">
            {status.grantTarget}
          </p>
        </div>
      </div>
    );
  }

  return (
    <div className="flex h-full items-center-safe justify-center overflow-y-auto bg-neutral-50 p-8">
      <div className="w-full max-w-xl rounded-xl border border-neutral-200 bg-white p-6 shadow-sm">
        {wasRevoked ? (
          <div className="mb-4 rounded-lg border border-amber-300 bg-amber-50 px-3 py-2">
            <h1 className="text-sm font-semibold text-amber-900">
              Full Disk Access was turned off
            </h1>
            <p className="mt-1 text-sm text-amber-800">
              macOS just revoked this app's access to your messages. Turn it back on to continue —
              nothing else was lost.
            </p>
          </div>
        ) : (
          <>
            <h1 className="text-base font-semibold text-neutral-900">
              Allow access to your messages
            </h1>
            <p className="mt-1.5 text-sm leading-relaxed text-neutral-600">
              This app reads your local iMessage database to show your conversations. macOS keeps it
              behind <strong className="font-medium">Full Disk Access</strong>, which only you can
              switch on. Access is read-only, and messages stay on this Mac unless you turn on the
              cloud copy.
            </p>
          </>
        )}

        <ol className="mt-5 flex flex-col gap-3 text-sm text-neutral-700">
          <Step number={1}>
            Open <strong className="font-medium">Privacy &amp; Security → Full Disk Access</strong>{' '}
            with the button below.
          </Step>
          {status.isBundled ? (
            <Step number={2}>
              Switch on <strong className="font-medium">{status.grantTargetName}</strong>. If it
              isn't in the list, click <strong className="font-medium">+</strong>, then use{' '}
              <em>Show in Finder</em> here and drag it into the window.
            </Step>
          ) : (
            // Under `tauri dev` the binary is not its own TCC subject, so pointing the
            // user at its own entry would send them somewhere that cannot work.
            <Step number={2}>
              Switch on <strong className="font-medium">the terminal you launched this from</strong>{' '}
              (Ghostty, Terminal, iTerm…) — <em>not</em>{' '}
              <span className="font-mono">{status.grantTargetName}</span>. macOS credits this
              binary's file access to whatever launched it, so its own entry has no effect.
            </Step>
          )}
          <Step number={3}>
            {status.isBundled ? (
              <>
                When macOS offers <strong className="font-medium">Quit &amp; Reopen</strong>, accept
                it — the grant only reaches the app on relaunch.
                {status.canRestart && (
                  <>
                    {' '}
                    Use <em>Restart&nbsp;app</em> below if it doesn't ask.
                  </>
                )}
              </>
            ) : (
              <>
                Fully quit the terminal (<strong className="font-medium">⌘Q</strong> — closing the
                window is not enough), reopen it, and run{' '}
                <code className="font-mono">bun run app</code> again.
              </>
            )}
          </Step>
        </ol>

        <div className="mt-5 flex flex-wrap gap-2">
          <Button className={PRIMARY_BUTTON} onPress={() => run(openFullDiskAccessSettings)}>
            Open System Settings
          </Button>
          {status.isBundled && (
            <Button className={SECONDARY_BUTTON} onPress={() => run(revealAppInFinder)}>
              Show in Finder
            </Button>
          )}
          <Button className={SECONDARY_BUTTON} onPress={onRecheck}>
            Check again
          </Button>
          {status.canRestart && (
            <Button className={SECONDARY_BUTTON} onPress={() => run(restartApp)}>
              Restart app
            </Button>
          )}
        </div>

        <div className="mt-5 flex items-center gap-2 border-t border-neutral-200 pt-4">
          <span className="size-2 shrink-0 motion-safe:animate-pulse rounded-full bg-amber-500" />
          <p className="text-xs text-neutral-500">
            Waiting for access — this screen disappears on its own once it's granted.
          </p>
        </div>

        <p className="mt-3 break-all font-mono text-[11px] leading-relaxed text-neutral-400">
          {status.grantTarget}
        </p>

        {!status.isBundled && (
          <p className="mt-3 rounded-md bg-neutral-50 px-3 py-2 text-xs leading-relaxed text-neutral-600">
            This is a <code className="font-mono">tauri dev</code> build, so the grant behaves
            differently than it will for users: the binary is ad-hoc signed and launched by your
            shell, which makes the terminal the subject macOS checks — and any rebuild re-signs it,
            voiding whatever was granted. Neither applies to the packaged app (
            <code className="font-mono">bun run app:build</code>), where this is a one-time switch.
            For day-to-day development, skip permissions entirely and point{' '}
            <code className="font-mono">CHAT_DB_PATH</code> at a fixture copy — see{' '}
            <code className="font-mono">desktop/README.md</code>.
          </p>
        )}

        {(actionError ?? status.error) && (
          <p className="mt-3 rounded-md border border-red-200 bg-red-50 px-3 py-2 font-mono text-xs text-red-800">
            {actionError ?? status.error}
          </p>
        )}
      </div>
    </div>
  );
}

function Step({ number, children }: { number: number; children: ReactNode }) {
  return (
    <li className="flex gap-3">
      <span className="flex size-5 shrink-0 items-center justify-center rounded-full bg-neutral-50 text-xs font-medium text-neutral-600">
        {number}
      </span>
      <span className="leading-relaxed">{children}</span>
    </li>
  );
}
