/** Under `tauri dev`, macOS credits file access to the terminal, so granting the binary does nothing. */
export function DevAccessSteps() {
  return (
    <p className="mt-5 rounded-lg border border-neutral-200 bg-white px-4 py-3 text-left text-xs leading-relaxed text-neutral-600">
      Dev build: turn on access for your terminal, not Overlook. Then quit the terminal, reopen it
      and run <code className="font-mono">bun run app</code> again. Or point{' '}
      <code className="font-mono">CHAT_DB_PATH</code> at a fixture and skip this.
    </p>
  );
}
