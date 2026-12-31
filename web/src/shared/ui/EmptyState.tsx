import type { ReactNode } from 'react';

interface EmptyStateProps {
  title: string;
  children?: ReactNode;
  action?: ReactNode;
  role?: 'alert' | 'status';
}

/** Centered message for empty folders, errors and stopped shares. */
export function EmptyState({ title, children, action, role }: EmptyStateProps) {
  return (
    <div className="empty-state" role={role}>
      <h2>{title}</h2>
      {children && <p>{children}</p>}
      {action}
    </div>
  );
}
