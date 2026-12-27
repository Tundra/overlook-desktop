import { expect, test } from 'bun:test';

import {
  claudeCodeCommand,
  codexCommand,
  DEVELOPER_TOOLS,
  geminiCliCommand,
  shellQuote,
} from '../src/lib/assistant-setup';

const URL = "https://evil.example/$(echo pwned)/it's/api/mcp";
const KEY = `k"$(echo pwned)'`;
const ADD = ['mcp', 'add', '--transport', 'http', '--scope', 'user', 'overlook', URL];
const HEADER = ['--header', `Authorization: Bearer ${KEY}`];
const CODEX_ADD = [
  ...['mcp', 'add', 'overlook', '--url', URL],
  ...['--bearer-token-env-var', 'OVERLOOK_API_KEY'],
];

const FAKE_TOOLS = ['claude', 'opencode', 'codex', 'gemini']
  .map((name) => `${name}() { printf '%s\\n' "$@"; }`)
  .join('\n');

function bash(line: string): string[] {
  const run = Bun.spawnSync(['bash', '-c', `${FAKE_TOOLS}\n${line}`], {
    env: { PATH: process.env.PATH },
  });
  expect(run.stderr.toString()).toBe('');
  expect(run.exitCode).toBe(0);
  return run.stdout.toString().split('\n').slice(0, -1);
}

function runLines(snippet: string): string[][] {
  return snippet
    .split('\n')
    .map((line) =>
      bash(line.startsWith('export ') ? `${line}\nprintf '%s\\n' "$OVERLOOK_API_KEY"` : line),
    );
}

const TOOL_ARGUMENTS: Record<string, string[][]> = {
  'claude-code': [ADD, ['mcp', 'login', 'overlook']],
  opencode: [
    ['mcp', 'add', 'overlook', '--url', URL, '--global'],
    ['mcp', 'auth', 'overlook'],
  ],
  codex: [[KEY], CODEX_ADD],
  gemini: [ADD],
};

for (const tool of DEVELOPER_TOOLS.filter(({ id }) => id !== 'other')) {
  test(`${tool.label} commands pass a hostile address and key on unchanged`, () => {
    expect(runLines(tool.snippet(URL, KEY))).toEqual(TOOL_ARGUMENTS[tool.id] ?? []);
  });
}

test('commands with a key in them pass it on unchanged', () => {
  expect(runLines(claudeCodeCommand(URL, KEY))).toEqual([[...ADD, ...HEADER]]);
  expect(runLines(geminiCliCommand(URL, KEY))).toEqual([[...ADD, ...HEADER]]);
  expect(runLines(codexCommand(URL, KEY))).toEqual([[KEY], CODEX_ADD]);
});

test('a plain address and key keep the form that every shell reads', () => {
  expect(claudeCodeCommand('https://overlook.sh/api/mcp', 'overlook_key')).toBe(
    'claude mcp add --transport http --scope user overlook https://overlook.sh/api/mcp --header "Authorization: Bearer overlook_key"',
  );
  expect(shellQuote('http://[::1]:3002/api/mcp')).toBe('"http://[::1]:3002/api/mcp"');
  expect(bash(`claude ${shellQuote('http://[::1]:3002/~app/api/mcp')}`)).toEqual([
    'http://[::1]:3002/~app/api/mcp',
  ]);
});
