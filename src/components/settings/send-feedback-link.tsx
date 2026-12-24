import { useState } from 'react';
import { Button } from 'react-aria-components';

import { openUrl } from '../../lib/bridge';
import { buttonClass } from '../../lib/button-class';

const ADDRESS = 'support@overlook.sh';

export function SendFeedbackLink({ version }: { version?: string }) {
  const [error, setError] = useState<string>();

  async function open() {
    const subject = version
      ? `Overlook desktop feedback (${version})`
      : 'Overlook desktop feedback';
    setError(undefined);
    try {
      await openUrl(`mailto:${ADDRESS}?subject=${encodeURIComponent(subject)}`);
    } catch (err) {
      setError(String(err));
    }
  }

  return (
    <div>
      <div className="flex items-center justify-between gap-2">
        <p className="text-sm text-neutral-700">
          Feedback <span className="text-neutral-500">{ADDRESS}</span>
        </p>
        <Button onPress={() => void open()} className={buttonClass()}>
          Send feedback
        </Button>
      </div>
      {error && <p className="mt-1.5 text-xs text-red-600">{error}</p>}
    </div>
  );
}
