import type { Icon } from '@tabler/icons-react';
import { Link, useRouterState } from '@tanstack/react-router';

import { BetaBadge } from '../ui/beta-badge';
import { StatusDot, type StatusTone } from '../ui/status-dot';

export type NavIndicator = { tone: StatusTone; label: string };

export type NavRoute = '/ai' | '/microsoft' | '/imessage' | '/people' | '/settings';

export function NavLink({
  to,
  label,
  icon: NavIcon,
  beta,
  badge,
  indicator,
}: {
  to: NavRoute;
  label: string;
  icon: Icon;
  beta?: boolean;
  badge?: string;
  indicator?: NavIndicator;
}) {
  const pathname = useRouterState({ select: (s) => s.location.pathname });
  const isActive = pathname.startsWith(to);

  return (
    <Link
      to={to}
      className={`flex items-center justify-between gap-2.5 rounded-lg px-3 py-2 text-sm font-medium transition-colors ${
        isActive
          ? 'bg-neutral-200/70 text-neutral-900'
          : 'text-neutral-600 hover:bg-neutral-100 hover:text-neutral-900'
      }`}
    >
      <span className="flex min-w-0 items-center gap-2.5">
        <NavIcon size={18} stroke={1.5} className="shrink-0" />
        <span className="truncate">{label}</span>
        {beta && <BetaBadge />}
      </span>
      {badge && (
        <span className="shrink-0 rounded-full bg-amber-50 px-2 py-0.5 text-[11px] font-medium text-amber-700">
          {badge}
        </span>
      )}
      {indicator && <StatusDot tone={indicator.tone} label={indicator.label} />}
    </Link>
  );
}
