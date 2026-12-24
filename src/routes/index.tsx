import { createFileRoute, Navigate } from '@tanstack/react-router';

import { useAppStore } from '../lib/store';

export const Route = createFileRoute('/')({ component: IndexRedirect });

function IndexRedirect() {
  const capabilities = useAppStore((s) => s.capabilities);
  if (!capabilities) return null;
  return <Navigate to={capabilities.imessage ? '/imessage' : '/ai'} replace />;
}
