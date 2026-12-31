import { useEffect, useId, useRef, useState, type ReactNode } from 'react';
import { Button } from './Button';
import type { IconName } from './Icon';

export interface MenuOption<T extends string> {
  value: T;
  label: string;
}

interface MenuProps<T extends string> {
  label: string;
  icon?: IconName;
  buttonText?: ReactNode;
  options: readonly MenuOption<T>[];
  value: T;
  onSelect: (v: T) => void;
}

/** A small single-choice menu button (sort menu, etc.). */
export function Menu<T extends string>({
  label,
  icon,
  buttonText,
  options,
  value,
  onSelect,
}: MenuProps<T>) {
  const [open, setOpen] = useState(false);
  const root = useRef<HTMLDivElement>(null);
  const id = useId();

  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent | TouchEvent) => {
      if (root.current && !root.current.contains(e.target as Node)) setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        setOpen(false);
        root.current?.querySelector('button')?.focus();
      }
    };
    document.addEventListener('mousedown', onDown);
    document.addEventListener('touchstart', onDown);
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('mousedown', onDown);
      document.removeEventListener('touchstart', onDown);
      document.removeEventListener('keydown', onKey);
    };
  }, [open]);

  useEffect(() => {
    if (open) root.current?.querySelector<HTMLElement>('[role="menuitemradio"]')?.focus();
  }, [open]);

  return (
    <div className="menu" ref={root}>
      <Button
        icon={icon}
        aria-label={label}
        aria-haspopup="menu"
        aria-expanded={open}
        aria-controls={open ? id : undefined}
        onClick={() => setOpen((o) => !o)}
      >
        {buttonText}
      </Button>
      {open && (
        <ul className="menu-list" role="menu" id={id} aria-label={label}>
          {options.map((o) => (
            <li key={o.value} role="none">
              <button
                type="button"
                role="menuitemradio"
                aria-checked={o.value === value}
                className="menu-item"
                onClick={() => {
                  onSelect(o.value);
                  setOpen(false);
                }}
                onKeyDown={(e) => {
                  const items = [
                    ...(root.current?.querySelectorAll<HTMLElement>('[role="menuitemradio"]') ??
                      []),
                  ];
                  const i = items.indexOf(e.currentTarget);
                  if (e.key === 'ArrowDown') {
                    e.preventDefault();
                    items[(i + 1) % items.length]?.focus();
                  } else if (e.key === 'ArrowUp') {
                    e.preventDefault();
                    items[(i - 1 + items.length) % items.length]?.focus();
                  }
                }}
              >
                {o.label}
              </button>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
