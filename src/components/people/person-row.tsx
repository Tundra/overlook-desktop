import type { Person } from '../../lib/bridge';
import { formatRelative } from '../../lib/format';
import { ChatMenu } from '../chat-menu';
import { HiddenFromAiIcon } from '../hidden-from-ai-icon';
import { AddChoice } from './add-choice';
import { PersonPrimaryAction } from './person-primary-action';
import { StateBadge } from './state-badge';
import { usePersonActions } from './use-person-actions';

interface PersonRowProps {
  person: Person;
  onChanged: () => void;
}

export function PersonRow({ person, onChanged }: PersonRowProps) {
  const actions = usePersonActions(person, onChanged);
  const lastAt = person.lastMessageAt ? formatRelative(Date.parse(person.lastMessageAt)) : '';

  return (
    <li className="border-b border-neutral-100 px-6 py-2.5">
      <div className="flex items-center gap-3">
        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-1.5">
            <span className="truncate text-sm font-medium text-neutral-900">{person.name}</span>
            {person.hiddenFromAi && (
              <HiddenFromAiIcon
                reason={
                  person.personHidden
                    ? 'Hidden from AI, along with every chat they are in'
                    : 'This chat is hidden from AI'
                }
              />
            )}
          </div>
          <p className="truncate text-xs text-neutral-500">
            {[person.handle, lastAt].filter(Boolean).join(' · ')}
          </p>
        </div>
        {person.state !== 'mac' && <StateBadge state={person.state} />}
        {!actions.candidates && (
          <PersonPrimaryAction
            state={person.state}
            isPending={actions.isPending}
            onAdd={() => void actions.add({ kind: 'auto' })}
            onOpen={() => void actions.open()}
          />
        )}
        <ChatMenu
          hiddenFromAi={person.hiddenFromAi}
          isDisabled={actions.isPending}
          description={person.state === 'mac' ? undefined : 'Includes group chats they are in'}
          onToggleHidden={() => void actions.toggleHidden()}
        />
      </div>
      {actions.candidates && (
        <AddChoice
          candidates={actions.candidates}
          isPending={actions.isPending}
          onLink={(connectionId) => void actions.add({ kind: 'link', connectionId })}
          onCreate={() => void actions.add({ kind: 'create' })}
          onCancel={actions.cancelChoice}
        />
      )}
      {actions.error && <p className="mt-1 text-xs text-red-600">{actions.error}</p>}
    </li>
  );
}
