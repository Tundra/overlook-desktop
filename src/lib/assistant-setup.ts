export const KEY_PLACEHOLDER = 'YOUR_API_KEY';

const CONNECTOR_NAME = 'Overlook';

/** ChatGPT cannot prefill the form, and may show its Plugins page instead of opening it. */
export const CHATGPT_ADD_URL =
  'https://chatgpt.com/plugins#settings/Connectors?create-connector=true&redirectAfter=%2Fplugins';

/** Google's page for custom apps; it has no prefill link, and hides the option from some accounts. */
export const GEMINI_ADD_URL = 'https://gemini.google.com/apps';

function claudeAddUrl(settingsPath: string, mcpUrl: string): string {
  const url = new URL(settingsPath, 'https://claude.ai');
  url.searchParams.set('modal', 'add-custom-connector');
  url.searchParams.set('connectorName', CONNECTOR_NAME);
  url.searchParams.set('connectorUrl', mcpUrl);
  return url.href;
}

/** Opens Claude's "Add custom connector" window with Overlook filled in. */
export function claudeConnectorUrl(mcpUrl: string): string {
  return claudeAddUrl('/customize/connectors', mcpUrl);
}

/** The same window for a Team or Enterprise owner, who adds it for everyone. */
export function claudeOrgConnectorUrl(mcpUrl: string): string {
  return claudeAddUrl('/admin-settings/connectors', mcpUrl);
}

export const CLAUDE_STEPS: readonly string[] = [
  'Press Continue if you see it, then Add.',
  'Press Connect, then Approve.',
  'Start a new chat and ask about someone you know.',
];

export const CHATGPT_STEPS: readonly string[] = [
  'Press +, then “Add custom MCP server”. Skip this if a form is already open.',
  'Name it Overlook and paste the address as the Server URL.',
  'Choose OAuth, tick the box, and press “Create as a plugin”.',
  'Press Approve, then install the plugin.',
  'In a new chat, type @Overlook and your question.',
];

export const GEMINI_STEPS: readonly string[] = [
  'Press “+ Custom”. Not there? Open Settings, then Connected Apps, and find “Custom apps”.',
  'Paste the address and press Next.',
  'Follow the steps on screen, then press Approve when Overlook asks.',
  'In a new chat, type @Overlook and your question.',
];

export type DeveloperTool = {
  id: string;
  label: string;
  needsKey: boolean;
  note?: string;
  snippet: (mcpUrl: string, apiKey?: string) => string;
};

/** Plain values keep the form that also works in cmd.exe; anything else gets single quotes. */
export function shellQuote(value: string): string {
  if (/^[\w.:/-]+$/.test(value)) return value;
  if (/^[\w.:/ ~=[\]-]+$/.test(value)) return `"${value}"`;
  return `'${value.replaceAll("'", "'\\''")}'`;
}

const SIGN_IN_NOTE = 'The second command opens your browser to sign in.';

export const DEVELOPER_TOOLS: readonly DeveloperTool[] = [
  {
    id: 'claude-code',
    label: 'Claude Code',
    needsKey: false,
    note: SIGN_IN_NOTE,
    snippet: (mcpUrl) =>
      `claude mcp add --transport http --scope user overlook ${shellQuote(mcpUrl)}\nclaude mcp login overlook`,
  },
  {
    id: 'opencode',
    label: 'opencode',
    needsKey: false,
    note: SIGN_IN_NOTE,
    snippet: (mcpUrl) =>
      `opencode mcp add overlook --url ${shellQuote(mcpUrl)} --global\nopencode mcp auth overlook`,
  },
  {
    id: 'codex',
    label: 'Codex',
    needsKey: true,
    note: 'Add the first line to your shell profile, so Codex finds the key next time.',
    snippet: codexCommand,
  },
  {
    id: 'gemini',
    label: 'Gemini CLI',
    needsKey: false,
    note: 'Then type /mcp auth overlook in Gemini CLI to sign in.',
    snippet: (mcpUrl) =>
      `gemini mcp add --transport http --scope user overlook ${shellQuote(mcpUrl)}`,
  },
  {
    id: 'other',
    label: 'Other',
    needsKey: true,
    note: 'Works in Cursor, Windsurf and most other MCP apps.',
    snippet: genericMcpJson,
  },
];

export function claudeCodeCommand(mcpUrl: string, apiKey = KEY_PLACEHOLDER): string {
  return `claude mcp add --transport http --scope user overlook ${shellQuote(mcpUrl)} --header ${shellQuote(`Authorization: Bearer ${apiKey}`)}`;
}

export function geminiCliCommand(mcpUrl: string, apiKey = KEY_PLACEHOLDER): string {
  return `gemini mcp add --transport http --scope user overlook ${shellQuote(mcpUrl)} --header ${shellQuote(`Authorization: Bearer ${apiKey}`)}`;
}

export function codexCommand(mcpUrl: string, apiKey = KEY_PLACEHOLDER): string {
  return `export OVERLOOK_API_KEY=${shellQuote(apiKey)}\ncodex mcp add overlook --url ${shellQuote(mcpUrl)} --bearer-token-env-var OVERLOOK_API_KEY`;
}

export function genericMcpJson(mcpUrl: string, apiKey = KEY_PLACEHOLDER): string {
  return JSON.stringify(
    {
      mcpServers: {
        overlook: {
          type: 'http',
          url: mcpUrl,
          headers: { Authorization: `Bearer ${apiKey}` },
        },
      },
    },
    null,
    2,
  );
}
