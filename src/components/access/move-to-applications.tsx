import { OverlookMark } from '../ui/overlook-mark';
import { TextButton } from './text-button';

/** macOS runs a downloaded app from a temporary copy, which can never be given access. */
export function MoveToApplications({ appName, onSkip }: { appName: string; onSkip?: () => void }) {
  return (
    <div className="flex h-full items-center-safe justify-center overflow-y-auto bg-neutral-50 p-8 select-none">
      <div className="flex w-full max-w-md flex-col items-center text-center">
        <OverlookMark className="h-12 w-12 text-neutral-900" />
        <h1 className="mt-5 text-2xl font-semibold tracking-tight text-neutral-900">
          Move Overlook to Applications
        </h1>
        <p className="mt-2 text-sm leading-relaxed text-pretty text-neutral-600">
          Quit Overlook (⌘Q), drag {appName} into Applications in Finder, then open it from there.
        </p>
        {onSkip && (
          <div className="mt-6">
            <TextButton onPress={onSkip}>Not now</TextButton>
          </div>
        )}
      </div>
    </div>
  );
}
