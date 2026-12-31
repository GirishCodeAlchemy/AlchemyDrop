import { useEffect, useRef, type ChangeEvent, type MouseEvent } from 'react';

interface CheckboxProps {
  checked: boolean;
  indeterminate?: boolean;
  label: string;
  onChange: (e: ChangeEvent<HTMLInputElement>) => void;
  onClick?: (e: MouseEvent<HTMLInputElement>) => void;
  tabIndex?: number;
}

/** Native checkbox with an accessible name and an indeterminate state. */
export function Checkbox({
  checked,
  indeterminate = false,
  label,
  onChange,
  onClick,
  tabIndex,
}: CheckboxProps) {
  const ref = useRef<HTMLInputElement>(null);
  useEffect(() => {
    if (ref.current) ref.current.indeterminate = indeterminate;
  }, [indeterminate]);
  return (
    <label className="checkbox" onClick={(e) => e.stopPropagation()}>
      <input
        ref={ref}
        type="checkbox"
        checked={checked}
        aria-label={label}
        aria-checked={indeterminate ? 'mixed' : checked}
        onChange={onChange}
        onClick={onClick}
        tabIndex={tabIndex ?? 0}
      />
    </label>
  );
}
