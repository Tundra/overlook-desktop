import { IconSearch } from '@tabler/icons-react';
import { Input, SearchField } from 'react-aria-components';

export function PeopleSearch({
  value,
  onChange,
}: {
  value: string;
  onChange: (value: string) => void;
}) {
  return (
    <SearchField
      value={value}
      onChange={onChange}
      aria-label="Search people"
      className="relative flex items-center"
    >
      <IconSearch
        size={14}
        stroke={1.75}
        className="pointer-events-none absolute left-2.5 z-10 text-neutral-400"
        aria-hidden
      />
      <Input
        placeholder="Search by name, number or email"
        className="w-full rounded-md border border-neutral-200 bg-white py-1.5 pl-8 pr-2 text-sm outline-none placeholder:text-neutral-400 focus:ring-2 focus:ring-neutral-400 [&::-webkit-search-cancel-button]:hidden"
      />
    </SearchField>
  );
}
