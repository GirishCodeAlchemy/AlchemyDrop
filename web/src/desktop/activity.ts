import { useEffect } from 'react';
import type { AdminEvent } from '@shared/api/generated/AdminEvent';
import type { StopReason } from '@shared/api/generated/StopReason';
import { useToasts } from '@shared/ui';
import type { DesktopClient } from './TauriAdminClient';

const STOPPED: Partial<Record<StopReason, string>> = {
  user: 'Sharing stopped.',
  expired: 'A share expired.',
  max_downloads_reached: 'A share reached its download limit and ended.',
};

/**
 * In-window notifications (system notifications are unreliable without an app
 * bundle): a receiver connected, a download completed, a share ended.
 * Warnings are already toasted by `useAdmin`.
 */
export function toastFor(event: AdminEvent, labels: Map<number, string>): string | undefined {
  switch (event.type) {
    case 'session_opened':
      return `${event.session.ip} connected (${event.session.user_agent}).`;
    case 'transfer_started':
      labels.set(event.transfer.id, event.transfer.label);
      return undefined;
    case 'transfer_finished': {
      const label = labels.get(event.transfer);
      labels.delete(event.transfer);
      return event.outcome === 'completed' && label !== undefined
        ? `Download completed: ${label}`
        : undefined;
    }
    case 'share_stopped':
      return STOPPED[event.reason];
    default:
      return undefined;
  }
}

/** Shows [`toastFor`] messages for as long as the window is mounted. */
export function useActivityToasts(client: DesktopClient): void {
  const show = useToasts((s) => s.show);
  useEffect(() => {
    const labels = new Map<number, string>();
    return client.subscribe((event) => {
      const text = toastFor(event, labels);
      if (text) show(text);
    });
  }, [client, show]);
}
