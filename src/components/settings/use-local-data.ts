import { useCallback, useEffect, useState } from 'react';

import { getLocalDataStatus, type LocalDataStatus } from '../../lib/bridge';

/** Read again each time `isActive` turns true, because the files grow in the background. */
export function useLocalData(isActive = true) {
  const [status, setStatus] = useState<LocalDataStatus>();

  const refresh = useCallback(async () => setStatus(await getLocalDataStatus()), []);

  useEffect(() => {
    if (isActive) void refresh();
  }, [isActive, refresh]);

  return { status, refresh };
}
