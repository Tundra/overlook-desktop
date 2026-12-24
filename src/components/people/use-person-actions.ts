import { useState } from 'react';

import {
  type AddAction,
  type AddCandidate,
  addPerson,
  openUrl,
  type Person,
  setPersonHiddenFromAi,
} from '../../lib/bridge';
import { useAppStore } from '../../lib/store';
import { peopleErrorMessage } from './people-error';
import { usePeopleStore } from './people-store';

/** Path of a contact page in the web app. */
function contactPath(connectionId?: string): string {
  return connectionId
    ? `/home/connections/${encodeURIComponent(connectionId)}`
    : '/home/connections';
}

export function usePersonActions(person: Person, onChanged: () => void) {
  const serverUrl = useAppStore((s) => s.bridge?.serverUrl);
  const connectionId = usePeopleStore((s) => s.connectionIds[person.chatGuid]);
  const rememberConnection = usePeopleStore((s) => s.rememberConnection);
  const [isPending, setIsPending] = useState(false);
  const [candidates, setCandidates] = useState<AddCandidate[]>();
  const [error, setError] = useState<string>();

  async function add(action: AddAction) {
    setIsPending(true);
    setError(undefined);
    try {
      const response = await addPerson(person.chatGuid, action);
      if (response.status === 'needs-choice') {
        setCandidates(response.candidates);
        return;
      }
      setCandidates(undefined);
      if (response.connectionId) rememberConnection(person.chatGuid, response.connectionId);
      onChanged();
    } catch (err) {
      setError(peopleErrorMessage(err));
    } finally {
      setIsPending(false);
    }
  }

  async function open() {
    if (!serverUrl) return;
    setError(undefined);
    try {
      await openUrl(`${serverUrl.replace(/\/+$/, '')}${contactPath(connectionId)}`);
    } catch (err) {
      setError(String(err));
    }
  }

  async function toggleHidden() {
    setIsPending(true);
    setError(undefined);
    try {
      await setPersonHiddenFromAi(person.chatGuid, !person.hiddenFromAi);
      onChanged();
    } catch (err) {
      setError(peopleErrorMessage(err));
    } finally {
      setIsPending(false);
    }
  }

  const cancelChoice = () => setCandidates(undefined);

  return { isPending, candidates, error, add, cancelChoice, open, toggleHidden };
}
