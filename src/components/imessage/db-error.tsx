interface DbErrorProps {
  message: string;
}

/**
 * The Rust-side error text is written to be shown to a human as-is (it includes
 * the Full Disk Access instructions), so render it verbatim.
 */
export function DbError({ message }: DbErrorProps) {
  return (
    <div className="flex flex-1 items-center justify-center p-8">
      <div className="max-w-xl rounded-lg border border-red-200 bg-red-50 p-4">
        <h2 className="mb-2 text-sm font-semibold text-red-900">Cannot read chat.db</h2>
        <pre className="whitespace-pre-wrap font-mono text-xs leading-relaxed text-red-800">
          {message}
        </pre>
      </div>
    </div>
  );
}
