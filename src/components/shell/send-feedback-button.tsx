import { IconMessageReport } from '@tabler/icons-react';
import { useState } from 'react';
import { Button } from 'react-aria-components';

import { getAppVersion, openUrl } from '../../lib/bridge';

const FEEDBACK_URL = 'https://tally.so/r/o9OpBV';

export function SendFeedbackButton() {
  const [error, setError] = useState<string>();

  async function open() {
    setError(undefined);
    try {
      const version = await getAppVersion();
      await openUrl(`${FEEDBACK_URL}?desktop_version=${encodeURIComponent(version)}`);
    } catch (err) {
      setError(String(err));
    }
  }

  return (
    <>
      <Button
        onPress={() => void open()}
        className="flex w-full cursor-pointer items-center gap-2.5 rounded-lg px-3 py-2 text-sm font-medium text-neutral-600 outline-none transition-colors hover:bg-neutral-100 hover:text-neutral-900 focus-visible:ring-2 focus-visible:ring-neutral-400"
      >
        <IconMessageReport size={18} stroke={1.5} className="shrink-0" />
        Send feedback
      </Button>
      {error && <p className="px-3 pt-1 text-xs text-red-600">{error}</p>}
    </>
  );
}
