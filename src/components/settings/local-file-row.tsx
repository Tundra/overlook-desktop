import { IconFolder } from '@tabler/icons-react';
import { Button } from 'react-aria-components';

import { type LocalFile, revealLocalData } from '../../lib/bridge';
import { buttonClass } from '../../lib/button-class';
import { DetailRow } from './detail-row';

interface LocalFileRowProps {
  file: LocalFile;
  label: string;
  size: string;
  /** Left out when the file is not on this Mac. */
  path?: string;
}

export function LocalFileRow({ file, label, size, path }: LocalFileRowProps) {
  return (
    <div>
      <DetailRow label={label} value={size} />
      {path && (
        <div className="mt-1 flex items-center justify-between gap-3">
          <span
            title={path}
            className="min-w-0 truncate font-mono text-xs text-neutral-400 select-all"
          >
            {path}
          </span>
          <Button onPress={() => void revealLocalData(file)} className={buttonClass()}>
            <IconFolder size={13} stroke={1.75} />
            Show in Finder
          </Button>
        </div>
      )}
    </div>
  );
}
