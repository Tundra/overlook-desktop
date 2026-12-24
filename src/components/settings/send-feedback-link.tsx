import { useState } from 'react';
import { Button } from 'react-aria-components';

import { openUrl } from '../../lib/bridge';
import { buttonClass } from '../../lib/button-class';

const FEEDBACK_URL = 'https://tally.so/r/o9OpBV';

export function SendFeedbackLink({ version }: { version?: string }) {
  const [error, setError] = useState<string>();

  async function open() {
    const query = version ? `?desktop_version=${encodeURIComponent(version)}` : '';
    setError(undefined);
    try {
      await openUrl(`${FEEDBACK_URL}${query}`);
    } catch (err) {
      setError(String(err));
    }
  }

  return (
    <div>
      <div className="flex items-center justify-between gap-2">
        <p className="text-sm text-neutral-700">
          Feedback <span className="text-neutral-500">Opens a form in your browser</span>
        </p>
        <Button onPress={() => void open()} className={buttonClass()}>
          Send feedback
        </Button>
      </div>
      {error && <p className="mt-1.5 text-xs text-red-600">{error}</p>}
    </div>
  );
}
