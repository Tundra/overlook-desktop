import { IconExternalLink } from '@tabler/icons-react';
import { Button } from 'react-aria-components';

import { openUrl } from '../../lib/bridge';
import { buttonClass } from '../../lib/button-class';
import { useAppStore } from '../../lib/store';

export function ManageInBrowserButton() {
  const serverUrl = useAppStore((s) => s.bridge?.serverUrl);

  return (
    <Button
      onPress={() => void openUrl(`${serverUrl ?? ''}/home/microsoft`)}
      isDisabled={!serverUrl}
      className={buttonClass()}
    >
      Manage in browser
      <IconExternalLink size={13} stroke={1.5} className="text-neutral-400" />
    </Button>
  );
}
