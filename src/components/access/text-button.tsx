import { Button, type ButtonProps } from 'react-aria-components';

export function TextButton(props: Omit<ButtonProps, 'className'>) {
  return (
    <Button
      {...props}
      className="cursor-pointer rounded-sm text-sm text-neutral-500 outline-none transition-colors hover:text-neutral-900 focus-visible:ring-2 focus-visible:ring-neutral-400"
    />
  );
}
