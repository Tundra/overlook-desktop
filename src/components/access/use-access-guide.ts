import { useCallback, useEffect, useState } from 'react';

import { closeAccessGuide, onAccessGuide, openFullDiskAccessSettings } from '../../lib/api';

/** `stuck`: the drag was refused, closed or impossible, so the by-hand steps show too. */
export type AccessStage = 'start' | 'guiding' | 'dropped' | 'stuck';

export function useAccessGuide() {
  const [stage, setStage] = useState<AccessStage>('start');
  const [error, setError] = useState<string>();

  useEffect(() => {
    const unlisten = onAccessGuide((step) =>
      // closing System Settings after a drop is part of finishing, not a failure
      setStage((stage) =>
        step === 'dropped' || (step === 'closed' && stage === 'dropped') ? 'dropped' : 'stuck',
      ),
    );
    return () => {
      void unlisten.then((stop) => stop());
      void closeAccessGuide();
    };
  }, []);

  const open = useCallback(async () => {
    setError(undefined);
    try {
      setStage((await openFullDiskAccessSettings()) ? 'guiding' : 'stuck');
    } catch (err) {
      setError(String(err));
      setStage('stuck');
    }
  }, []);

  const giveUp = useCallback(() => setStage('stuck'), []);

  return { stage, error, open, giveUp };
}
