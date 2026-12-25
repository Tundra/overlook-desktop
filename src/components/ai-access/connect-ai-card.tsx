import { IconBrandOpenai } from '@tabler/icons-react';

import {
  CHATGPT_ADD_URL,
  CHATGPT_STEPS,
  CLAUDE_STEPS,
  claudeConnectorUrl,
  GEMINI_ADD_URL,
  GEMINI_STEPS,
} from '../../lib/assistant-setup';
import { useAppStore } from '../../lib/store';
import { AssistantRow } from './assistant-row';
import { ClaudeMark } from './claude-mark';
import { CopyableCode } from './copyable-code';
import { DeveloperCommands } from './developer-commands';
import { GeminiMark } from './gemini-mark';

export function ConnectAiCard() {
  const serverUrl = useAppStore((s) => s.bridge?.serverUrl);
  const mcpUrl = serverUrl && `${serverUrl}/api/mcp`;

  function copyAddress() {
    // The steps show the address too, in case the copy fails
    if (mcpUrl) navigator.clipboard.writeText(mcpUrl).catch(() => {});
  }

  return (
    <div className="rounded-xl border border-neutral-200 bg-white p-4">
      <h2 className="text-sm font-semibold text-neutral-900">Connect your AI</h2>
      <div className="mt-1 divide-y divide-neutral-100">
        <AssistantRow
          name="Claude"
          icon={<ClaudeMark size={18} />}
          summary="Opens Claude, ready to add."
          url={mcpUrl && claudeConnectorUrl(mcpUrl)}
          steps={CLAUDE_STEPS}
        />
        <AssistantRow
          name="ChatGPT"
          icon={<IconBrandOpenai size={18} stroke={1.75} />}
          summary="Copies the address and opens ChatGPT. Paste it there."
          url={mcpUrl && CHATGPT_ADD_URL}
          steps={CHATGPT_STEPS}
          onOpen={copyAddress}
        >
          {mcpUrl && (
            <div className="mt-3">
              <CopyableCode text={mcpUrl} />
            </div>
          )}
          <p className="mt-3 text-xs text-neutral-500">
            No “Add custom MCP server”? Your ChatGPT plan or workspace doesn't allow it.
          </p>
        </AssistantRow>
        <AssistantRow
          name="Gemini"
          icon={<GeminiMark size={18} />}
          summary="Copies the address and opens Gemini. Needs a personal account."
          url={mcpUrl && GEMINI_ADD_URL}
          steps={GEMINI_STEPS}
          onOpen={copyAddress}
        >
          {mcpUrl && (
            <div className="mt-3">
              <CopyableCode text={mcpUrl} />
            </div>
          )}
          <p className="mt-3 text-xs text-neutral-500">
            Neither there? Google doesn't offer it to work or school accounts, or outside the US. It
            also needs English, History on, and an age of 18 or over.
          </p>
        </AssistantRow>
        {serverUrl && mcpUrl && <DeveloperCommands serverUrl={serverUrl} mcpUrl={mcpUrl} />}
      </div>
    </div>
  );
}
