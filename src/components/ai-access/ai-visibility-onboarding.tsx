import { useState } from 'react';
import { Button } from 'react-aria-components';

import { type AiVisibility, setAiVisibility } from '../../lib/bridge';
import { buttonClass } from '../../lib/button-class';
import { useAppStore } from '../../lib/store';
import { TitleBar } from '../shell/title-bar';
import { AiVisibilityRadioGroup } from './ai-visibility-radio-group';

export function AiVisibilityOnboarding() {
  const saved = useAppStore((s) => s.bridge?.aiVisibility ?? 'all');
  const [visibility, setVisibility] = useState<AiVisibility>(saved);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string>();

  async function confirm() {
    setError(undefined);
    setSaving(true);
    try {
      useAppStore.getState().setBridge(await setAiVisibility(visibility));
    } catch (err) {
      setError(String(err));
    } finally {
      setSaving(false);
    }
  }

  return (
    <div className="flex h-full flex-col bg-neutral-50">
      <TitleBar />
      <div className="flex min-h-0 flex-1 items-center-safe justify-center overflow-y-auto p-8">
        <div className="w-full max-w-xl rounded-xl border border-neutral-200 bg-white p-6 shadow-sm">
          <h1 className="text-base font-semibold text-neutral-900">Choose what your AI can read</h1>
          <p className="mt-1.5 text-sm leading-relaxed text-neutral-600">
            When your AI asks about your messages, this Mac looks up the answer and sends back only
            what you allow here. Until you choose, that is only people you added to Overlook and
            their groups.
          </p>

          <AiVisibilityRadioGroup
            value={visibility}
            onChange={setVisibility}
            isDisabled={saving}
            recommended="all"
            className="mt-5"
          />

          <div className="mt-5">
            <Button
              onPress={() => void confirm()}
              isDisabled={saving}
              className={buttonClass({ variant: 'primary', size: 'md' })}
            >
              {saving ? 'Saving…' : 'Continue'}
            </Button>
          </div>

          <p className="mt-5 border-t border-neutral-200 pt-4 text-xs text-neutral-500">
            You can change this at any time in AI Access, where you can also pause your AI. Any chat
            can be hidden from it too.
          </p>

          {error && (
            <p
              role="alert"
              className="mt-3 rounded-md border border-red-200 bg-red-50 px-3 py-2 font-mono text-xs text-red-800"
            >
              {error}
            </p>
          )}
        </div>
      </div>
    </div>
  );
}
