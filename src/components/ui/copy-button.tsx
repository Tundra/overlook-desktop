import { IconCheck, IconCopy } from '@tabler/icons-react';
import { useState } from 'react';
import { Button } from 'react-aria-components';

import { buttonClass } from '../../lib/button-class';

export function CopyButton({ text, label }: { text: string; label?: string }) {
  const [copied, setCopied] = useState(false);

  async function handleCopy() {
    await navigator.clipboard.writeText(text);
    setCopied(true);
    setTimeout(() => setCopied(false), 1500);
  }

  return (
    <Button
      onPress={handleCopy}
      aria-label={label ?? 'Copy'}
      className={buttonClass({ variant: 'ghost' })}
    >
      {copied ? (
        <>
          <IconCheck size={13} className="text-green-600" stroke={2} />
          Copied
        </>
      ) : (
        <>
          <IconCopy size={13} stroke={1.75} />
          {label ?? 'Copy'}
        </>
      )}
    </Button>
  );
}
