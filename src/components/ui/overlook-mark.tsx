export function OverlookMark({ className }: { className?: string }) {
  return (
    <svg
      viewBox="0 0 32 32"
      fill="none"
      stroke="currentColor"
      strokeWidth={2}
      strokeLinecap="round"
      strokeLinejoin="round"
      className={className}
      aria-hidden="true"
    >
      <circle cx="21.5" cy="9.5" r="3.5" />
      <path d="M3 26 11 14.5l5.5 7 3.5-4.5 9 9" />
    </svg>
  );
}
