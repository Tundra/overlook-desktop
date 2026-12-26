import { AiPauseSwitch } from './ai-pause-switch';
import { AiVisibilityChoice } from './ai-visibility-choice';

export function AiAccessCard() {
  return (
    <div className="rounded-xl border border-neutral-200 bg-white p-4">
      <h2 className="text-sm font-semibold text-neutral-900">What your AI can read</h2>
      <p className="mt-2 text-sm text-neutral-500">
        Overlook's server can't unpause AI or unhide chats you hide on this Mac.
      </p>
      <AiPauseSwitch />
      <AiVisibilityChoice />
    </div>
  );
}
