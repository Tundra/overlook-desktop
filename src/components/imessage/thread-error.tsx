import { Button } from 'react-aria-components';

import { buttonClass } from '../../lib/button-class';

interface ThreadErrorProps {
  message: string;
  onRetry: () => void;
}

export function ThreadError({ message, onRetry }: ThreadErrorProps) {
  return (
    <div
      role="alert"
      className="flex h-full flex-col items-center justify-center gap-3 text-center text-sm"
    >
      <div className="max-w-sm">
        <p className="font-medium text-neutral-900">Couldn't load this chat</p>
        <p className="mt-1 break-words text-neutral-500">{message}</p>
      </div>
      <Button onPress={onRetry} className={buttonClass()}>
        Try again
      </Button>
    </div>
  );
}
