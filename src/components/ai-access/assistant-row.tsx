import { IconChevronDown } from '@tabler/icons-react';
import { type ReactNode, useState } from 'react';
import { Button, Disclosure, DisclosurePanel } from 'react-aria-components';

import { openUrl } from '../../lib/bridge';
import { buttonClass } from '../../lib/button-class';

interface AssistantRowProps {
  name: string;
  icon: ReactNode;
  summary: string;
  url?: string;
  steps: readonly string[];
  /** Runs before the browser opens. */
  onOpen?: () => void;
  children?: ReactNode;
}

export function AssistantRow({
  name,
  icon,
  summary,
  url,
  steps,
  onOpen,
  children,
}: AssistantRowProps) {
  const [showSteps, setShowSteps] = useState(false);
  const [error, setError] = useState<string>();

  async function open() {
    if (!url) return;
    setError(undefined);
    setShowSteps(true);
    onOpen?.();
    try {
      await openUrl(url);
    } catch (err) {
      setError(String(err));
    }
  }

  return (
    <Disclosure isExpanded={showSteps} onExpandedChange={setShowSteps} className="py-3">
      <div className="flex items-center gap-3">
        <span className="flex size-9 shrink-0 items-center justify-center rounded-lg bg-neutral-100 text-neutral-900">
          {icon}
        </span>
        <div className="min-w-0 flex-1">
          <p className="text-sm font-medium text-neutral-900">{name}</p>
          <p className="mt-0.5 text-xs text-neutral-500">{summary}</p>
        </div>
        <Button
          onPress={() => void open()}
          isDisabled={!url}
          className={buttonClass({ variant: 'primary', size: 'md' })}
        >
          Add to {name}
        </Button>
      </div>
      {error && (
        <p role="alert" className="mt-2 ml-12 text-xs text-red-600">
          {error}
        </p>
      )}
      <Button
        slot="trigger"
        className="mt-2 ml-12 flex cursor-pointer items-center gap-1 rounded-md text-xs font-medium text-neutral-500 outline-none transition-colors hover:text-neutral-900 focus-visible:ring-2 focus-visible:ring-neutral-400"
      >
        {showSteps ? 'Hide steps' : 'Show steps'}
        <IconChevronDown
          size={13}
          className={`transition-transform duration-200 ease-out motion-reduce:transition-none ${showSteps ? 'rotate-180' : ''}`}
        />
      </Button>
      <DisclosurePanel className="motion-disclosure ml-12">
        <ol className="mt-2 list-outside list-decimal space-y-1.5 pl-4 text-sm text-neutral-600">
          {steps.map((step) => (
            <li key={step}>{step}</li>
          ))}
        </ol>
        {children}
      </DisclosurePanel>
    </Disclosure>
  );
}
