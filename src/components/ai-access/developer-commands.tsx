import { IconChevronDown, IconExternalLink } from '@tabler/icons-react';
import { useState } from 'react';
import {
  Button,
  Disclosure,
  DisclosurePanel,
  Tab,
  TabList,
  TabPanel,
  Tabs,
} from 'react-aria-components';

import { DEVELOPER_TOOLS, KEY_PLACEHOLDER } from '../../lib/assistant-setup';
import { openUrl } from '../../lib/bridge';
import { buttonClass } from '../../lib/button-class';
import { CopyableCode } from './copyable-code';

export function DeveloperCommands({ serverUrl, mcpUrl }: { serverUrl: string; mcpUrl: string }) {
  const [isExpanded, setIsExpanded] = useState(false);

  return (
    <Disclosure isExpanded={isExpanded} onExpandedChange={setIsExpanded} className="pt-3">
      <Button
        slot="trigger"
        className="flex w-full cursor-pointer items-center justify-between gap-3 rounded-md text-left text-sm text-neutral-700 outline-none transition-colors hover:text-neutral-900 focus-visible:ring-2 focus-visible:ring-neutral-400"
      >
        Claude Code, opencode and other tools
        <IconChevronDown
          size={14}
          className={`text-neutral-500 transition-transform duration-200 ease-out motion-reduce:transition-none ${isExpanded ? 'rotate-180' : ''}`}
        />
      </Button>
      <DisclosurePanel className="motion-disclosure">
        <Tabs className="mt-3">
          <TabList aria-label="Tool" className="flex flex-wrap gap-1">
            {DEVELOPER_TOOLS.map((tool) => (
              <Tab
                key={tool.id}
                id={tool.id}
                className="cursor-pointer rounded-lg px-2.5 py-1.5 text-xs font-medium text-neutral-500 outline-none transition-colors hover:text-neutral-900 selected:bg-neutral-100 selected:text-neutral-900 focus-visible:ring-2 focus-visible:ring-neutral-400"
              >
                {tool.label}
              </Tab>
            ))}
          </TabList>
          {DEVELOPER_TOOLS.map((tool) => (
            <TabPanel key={tool.id} id={tool.id} className="mt-3 space-y-2 outline-none">
              <CopyableCode text={tool.snippet(mcpUrl)} />
              <p className="text-xs text-neutral-500">
                {tool.needsKey
                  ? `Replace ${KEY_PLACEHOLDER} with your key. `
                  : 'No API key needed. '}
                {tool.note}
              </p>
            </TabPanel>
          ))}
        </Tabs>
        <Button
          onPress={() => void openUrl(`${serverUrl}/home/ai#developer`)}
          className={buttonClass({ className: 'mt-3' })}
        >
          Get an API key
          <IconExternalLink size={13} stroke={1.5} className="text-neutral-400" />
        </Button>
      </DisclosurePanel>
    </Disclosure>
  );
}
