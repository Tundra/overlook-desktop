import { useState } from 'react';
import { Button } from 'react-aria-components';

import { backUpData } from '../../lib/bridge';
import { buttonClass } from '../../lib/button-class';

interface BackUpButtonProps {
  label: string;
  isDisabled?: boolean;
  onBusyChange?: (isBusy: boolean) => void;
}

export function BackUpButton({ label, isDisabled, onBusyChange }: BackUpButtonProps) {
  const [isSaving, setIsSaving] = useState(false);
  const [savedAs, setSavedAs] = useState<string>();
  const [error, setError] = useState<string>();

  function setBusy(isBusy: boolean) {
    setIsSaving(isBusy);
    onBusyChange?.(isBusy);
  }

  async function backUp() {
    setBusy(true);
    setError(undefined);
    try {
      const name = await backUpData();
      if (name) setSavedAs(name);
    } catch (err) {
      setSavedAs(undefined);
      setError(String(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="flex min-w-0 flex-col items-start">
      <Button
        onPress={() => void backUp()}
        isDisabled={isDisabled || isSaving}
        className={buttonClass()}
      >
        {isSaving ? 'Backing up…' : label}
      </Button>
      <output className="block text-xs">
        {savedAs && !isSaving && (
          <span className="mt-1.5 block text-neutral-500">Saved as {savedAs}</span>
        )}
        {error && <span className="mt-1.5 block text-red-600">{error}</span>}
      </output>
    </div>
  );
}
