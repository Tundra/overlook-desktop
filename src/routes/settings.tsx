import { IconSettings } from '@tabler/icons-react';
import { createFileRoute } from '@tanstack/react-router';

import { AccountCard } from '../components/settings/account-card';
import { AppearanceCard } from '../components/settings/appearance-card';
import { DataPrivacyCard } from '../components/settings/data-privacy-card';
import { GeneralCard } from '../components/settings/general-card';
import { ImessageCard } from '../components/settings/imessage-card';
import { LocalDataCard } from '../components/settings/local-data-card';
import { SearchIndexCard } from '../components/settings/search-index-card';
import { PageHeader } from '../components/shell/page-header';

export const Route = createFileRoute('/settings')({ component: SettingsPage });

function SettingsPage() {
  return (
    <div className="h-full overflow-y-auto px-6 py-6">
      <div className="mx-auto w-full max-w-xl">
        <PageHeader icon={IconSettings} iconClassName="text-neutral-600" title="Settings" />
        <div className="space-y-4">
          <GeneralCard />
          <AppearanceCard />
          <AccountCard />
          <DataPrivacyCard />
          <ImessageCard />
          <SearchIndexCard />
          <LocalDataCard />
        </div>
      </div>
    </div>
  );
}
