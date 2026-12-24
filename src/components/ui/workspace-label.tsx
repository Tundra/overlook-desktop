export function WorkspaceLabel() {
  return (
    <div className="flex min-w-0 items-center gap-2 rounded-lg px-2 py-1.5">
      <div className="flex h-7 w-7 shrink-0 items-center justify-center rounded-md bg-neutral-900 text-xs font-bold text-white">
        P
      </div>
      <span className="truncate text-sm font-semibold tracking-tight">Personal</span>
    </div>
  );
}
