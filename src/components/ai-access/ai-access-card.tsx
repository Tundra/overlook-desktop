import { AiPauseSwitch } from './ai-pause-switch';
import { AiVisibilityChoice } from './ai-visibility-choice';

export function AiAccessCard() {
  return (
    <div className="rounded-xl border border-neutral-200 bg-white p-4">
      <h2 className="text-sm font-semibold text-neutral-900">What your AI can read</h2>
      <p className="mt-2 text-sm text-neutral-500">
        Pause, chats you hide here and the request limit are enforced on this Mac, so Overlook's
        server cannot override them. Who is added or hidden as a person comes from your contacts on
        Overlook's server; each change to who is added shows up below.
      </p>
      <AiPauseSwitch />
      <AiVisibilityChoice />
    </div>
  );
}
