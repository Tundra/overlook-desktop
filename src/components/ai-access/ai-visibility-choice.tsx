import { useState } from 'react';

import { type AiVisibility, setAiVisibility } from '../../lib/bridge';
import { useAppStore } from '../../lib/store';
import { AiVisibilityRadioGroup } from './ai-visibility-radio-group';

export function AiVisibilityChoice() {
  const visibility = useAppStore((s) => s.bridge?.aiVisibility ?? 'all');
  const [saving, setSaving] = useState(false);

  async function choose(next: AiVisibility) {
    setSaving(true);
    try {
      useAppStore.getState().setBridge(await setAiVisibility(next));
    } finally {
      setSaving(false);
    }
  }

  return (
    <AiVisibilityRadioGroup
      value={visibility}
      isDisabled={saving}
      onChange={(next) => void choose(next)}
      className="mt-3 border-t border-neutral-100 pt-3"
    />
  );
}
