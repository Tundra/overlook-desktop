const variants = {
  primary: 'border-transparent bg-primary text-on-primary hover:bg-primary-hover',
  secondary: 'border-neutral-200 bg-white text-neutral-700 hover:bg-neutral-100',
  danger: 'border-transparent bg-red-600 text-white hover:bg-red-700',
  ghost: 'border-transparent text-neutral-500 hover:bg-neutral-100 hover:text-neutral-900',
} as const;

const sizes = {
  sm: 'gap-1 rounded-md px-2.5 py-1 text-xs',
  md: 'gap-1.5 rounded-lg px-3.5 py-2 text-sm',
  icon: 'size-7 rounded-md',
} as const;

/** The web app's button styles, with sizes for a denser window. */
export function buttonClass({
  variant = 'secondary',
  size = 'sm',
  className = '',
}: {
  variant?: keyof typeof variants;
  size?: keyof typeof sizes;
  className?: string;
} = {}): string {
  return `press inline-flex shrink-0 cursor-pointer items-center justify-center whitespace-nowrap border font-medium outline-none focus-visible:ring-2 focus-visible:ring-neutral-400 disabled:cursor-default disabled:opacity-50 ${variants[variant]} ${sizes[size]} ${className}`.trimEnd();
}
