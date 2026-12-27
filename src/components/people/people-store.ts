import { create } from 'zustand';

import { useAppStore } from '../../lib/store';

/** The list only knows a contact's id once an add in this session returned it. */
interface PeopleStore {
  connectionIds: Record<string, string>;
  rememberConnection: (chatGuid: string, connectionId: string) => void;
}

export const usePeopleStore = create<PeopleStore>((set) => ({
  connectionIds: {},
  rememberConnection: (chatGuid, connectionId) =>
    set((s) => ({ connectionIds: { ...s.connectionIds, [chatGuid]: connectionId } })),
}));

// Contact ids belong to the account that added them.
useAppStore.subscribe((state, previous) => {
  if (state.bridge?.account?.email !== previous.bridge?.account?.email) {
    usePeopleStore.setState({ connectionIds: {} });
  }
});
