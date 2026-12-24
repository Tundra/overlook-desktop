import { CopyButton } from '../ui/copy-button';

export function CopyableCode({ text }: { text: string }) {
  return (
    <div className="flex items-start justify-between gap-2 rounded-lg border border-neutral-200 bg-neutral-50 px-3 py-2">
      <pre className="min-w-0 whitespace-pre-wrap break-all py-1 font-mono text-xs leading-relaxed text-neutral-900 select-text">
        {text}
      </pre>
      <CopyButton text={text} />
    </div>
  );
}
