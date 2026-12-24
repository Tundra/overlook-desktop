import { IconPlugConnected } from '@tabler/icons-react';
import { createFileRoute } from '@tanstack/react-router';

import { AiAccessCard } from '../components/ai-access/ai-access-card';
import { AiActivityList } from '../components/ai-access/ai-activity-list';
import { ConnectAiCard } from '../components/ai-access/connect-ai-card';
import { PageHeader } from '../components/shell/page-header';

export const Route = createFileRoute('/ai')({ component: AiAccessPage });

function AiAccessPage() {
  return (
    <div className="h-full overflow-y-auto px-6 py-6">
      <div className="mx-auto w-full max-w-xl">
        <PageHeader icon={IconPlugConnected} iconClassName="text-indigo-600" title="AI Access" />
        <div className="space-y-4">
          <ConnectAiCard />
          <AiAccessCard />
          <AiActivityList />
        </div>
      </div>
    </div>
  );
}
