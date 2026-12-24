import { create } from 'zustand';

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
