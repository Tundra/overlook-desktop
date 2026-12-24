import { Button } from 'react-aria-components';

import { openUrl } from '../../lib/bridge';

const LICENSE_URL = 'https://www.gnu.org/licenses/gpl-3.0.html';

export function LegalNotice() {
  return (
    <p className="text-xs text-neutral-500">
      Overlook for Mac. Copyright © 2026 Tundra Inc. Free software under the GNU General Public
      License, version 3, with no warranty.{' '}
      <Button
        onPress={() => void openUrl(LICENSE_URL)}
        className="cursor-default underline outline-none hover:text-neutral-700 focus-visible:text-neutral-700"
      >
        Read the license
      </Button>
    </p>
  );
}
