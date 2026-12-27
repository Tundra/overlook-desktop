import { useState } from 'react';
import { Button } from 'react-aria-components';

import { restartApp } from '../../lib/api';
import { buttonClass } from '../../lib/button-class';
import { useAppStore } from '../../lib/store';
import type { PermissionStatus } from '../../types';
import { OverlookMark } from '../ui/overlook-mark';
import { DevAccessSteps } from './dev-access-steps';
import { ManualSteps } from './manual-steps';
import { MoveToApplications } from './move-to-applications';
import { TextButton } from './text-button';
import { type AccessStage, useAccessGuide } from './use-access-guide';

const primaryLabels: Record<AccessStage, string> = {
  start: 'Turn on Full Disk Access',
  guiding: 'Back to System Settings',
  dropped: 'Restart Overlook',
  stuck: 'Try again',
};

export function AccessScreen({
  status,
  onSkip,
}: {
  status: PermissionStatus;
  onSkip?: () => void;
}) {
  const wasRevoked = useAppStore((s) => s.permissionWasRevoked);
  const guide = useAccessGuide();
  const [restartError, setRestartError] = useState<string>();

  const canFinish = guide.stage === 'dropped' && status.canRestart;
  const error = restartError ?? guide.error ?? status.error;

  function restart() {
    setRestartError(undefined);
    restartApp().catch((err) => setRestartError(String(err)));
  }

  function heading() {
    if (guide.stage === 'dropped') return ['Almost done'];
    if (wasRevoked) return ['Full Disk Access is off', 'Nothing was lost.'];
    return ['Let Overlook read your messages', 'Read-only. Stored on your Mac.'];
  }

  if (status.isTranslocated)
    return <MoveToApplications appName={status.grantTargetName} onSkip={onSkip} />;

  const [title, line] = heading();

  return (
    <div className="flex h-full items-center-safe justify-center overflow-y-auto bg-neutral-50 p-8 select-none">
      <div className="flex min-h-[26rem] w-full max-w-md flex-col items-center text-center">
        <OverlookMark className="h-12 w-12 text-neutral-900" />
        <div key={title} className="motion-swap mt-5">
          <h1 className="text-2xl font-semibold tracking-tight text-balance text-neutral-900">
            {title}
          </h1>
          {line && (
            <p className="mt-2 text-sm leading-relaxed text-pretty text-neutral-600">{line}</p>
          )}
        </div>

        {!status.isBundled && <DevAccessSteps />}

        <Button
          className={buttonClass({ variant: 'primary', size: 'md', className: 'mt-5' })}
          onPress={canFinish ? restart : () => void guide.open()}
        >
          {primaryLabels[guide.stage]}
        </Button>

        <div aria-live="polite" className="mt-6 w-full">
          <div key={guide.stage} className="motion-swap flex flex-col items-center gap-5">
            {guide.stage === 'guiding' && (
              <p className="flex items-center gap-2 text-sm text-neutral-500">
                <span className="size-2 rounded-full bg-primary motion-safe:animate-pulse" />
                Drag Overlook into the System Settings list
              </p>
            )}
            {guide.stage === 'stuck' && status.isBundled && <ManualSteps />}

            <div className="flex items-center gap-6">
              {guide.stage === 'dropped' && (
                <TextButton onPress={guide.giveUp}>Didn't work?</TextButton>
              )}
              {guide.stage === 'stuck' && status.canRestart && (
                <TextButton onPress={restart}>Already on? Restart Overlook</TextButton>
              )}
              {onSkip && guide.stage !== 'dropped' && (
                <TextButton onPress={onSkip}>Not now</TextButton>
              )}
            </div>

            {error && (
              <p
                role="alert"
                className="rounded-md border border-red-200 bg-red-50 px-3 py-2 font-mono text-xs text-red-800 select-text"
              >
                {error}
              </p>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
