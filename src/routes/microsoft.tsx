import { createFileRoute, redirect } from '@tanstack/react-router';

import { MicrosoftPage } from '../components/microsoft/microsoft-page';
import { outlookEnabled } from '../lib/features';

export const Route = createFileRoute('/microsoft')({
  beforeLoad: () => {
    if (!outlookEnabled) throw redirect({ to: '/' });
  },
  component: MicrosoftPage,
});
