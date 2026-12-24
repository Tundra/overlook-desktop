import type { Icon } from '@tabler/icons-react';
import type { ReactNode } from 'react';

export function PageHeader({
  icon: HeaderIcon,
  iconClassName,
  title,
  children,
}: {
  icon: Icon;
  iconClassName: string;
  title: string;
  children?: ReactNode;
}) {
  return (
    <div className="mb-4 flex items-center gap-2.5">
      <HeaderIcon size={22} stroke={1.5} className={iconClassName} />
      <h1 className="text-lg font-semibold tracking-tight">{title}</h1>
      {children}
    </div>
  );
}
