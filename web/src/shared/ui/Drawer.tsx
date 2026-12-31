import { useEffect, useRef, type ReactNode } from 'react';
import { Button } from './Button';

interface DrawerProps {
  title: string;
  onClose: () => void;
  children: ReactNode;
  /** Extra controls placed in the header (e.g. prev/next). */
  actions?: ReactNode;
}

const FOCUSABLE =
  'a[href], button:not(:disabled), input:not(:disabled), select, textarea, iframe, video[controls], audio[controls], [tabindex]:not([tabindex="-1"])';

/** Modal drawer: focus is trapped inside and restored to the opener on close. */
export function Drawer({ title, onClose, children, actions }: DrawerProps) {
  const panel = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const opener = document.activeElement as HTMLElement | null;
    const target =
      panel.current?.querySelector<HTMLElement>('button:not(:disabled)') ?? panel.current;
    target?.focus();
    return () => opener?.focus?.();
  }, []);

  // Escape closes the drawer even if focus has wandered outside it.
  useEffect(() => {
    const onDocKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') onClose();
    };
    document.addEventListener('keydown', onDocKey);
    return () => document.removeEventListener('keydown', onDocKey);
  }, [onClose]);

  const onKeyDown = (e: React.KeyboardEvent) => {
    if (e.key !== 'Tab' || !panel.current) return;
    const nodes = [...panel.current.querySelectorAll<HTMLElement>(FOCUSABLE)];
    if (nodes.length === 0) return;
    const first = nodes[0] as HTMLElement;
    const last = nodes[nodes.length - 1] as HTMLElement;
    if (e.shiftKey && document.activeElement === first) {
      e.preventDefault();
      last.focus();
    } else if (!e.shiftKey && document.activeElement === last) {
      e.preventDefault();
      first.focus();
    }
  };

  return (
    <div
      className="drawer-backdrop"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        className="drawer"
        role="dialog"
        aria-modal="true"
        aria-label={title}
        tabIndex={-1}
        ref={panel}
        onKeyDown={onKeyDown}
      >
        <div className="drawer-header">
          <h2 className="drawer-title">{title}</h2>
          {actions}
          <Button iconOnly icon="close" aria-label="Close preview" onClick={onClose} />
        </div>
        <div className="drawer-body">{children}</div>
      </div>
    </div>
  );
}
