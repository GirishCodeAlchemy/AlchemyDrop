import { useEffect } from 'react';
import type { TransferFinishedEvent } from '@shared/api/generated/TransferFinishedEvent';
import type { TransferProgressEvent } from '@shared/api/generated/TransferProgressEvent';
import type { TransferStartedEvent } from '@shared/api/generated/TransferStartedEvent';
import type { WarningEvent } from '@shared/api/generated/WarningEvent';
import { useToasts } from '@shared/ui';
import { eventsUrl } from '../../api/client';
import { useDownloads, useUi } from '../../app/stores';

function parse<T>(e: Event): T | null {
  try {
    return JSON.parse((e as MessageEvent<string>).data) as T;
  } catch {
    return null;
  }
}

/**
 * Subscribes to the sender's event stream (this session only) and feeds the downloads panel.
 * `EventSource` works in plain-HTTP contexts and reconnects by itself; the sender's
 * `share_stopped` event flips the connection pill to "Disconnected" immediately.
 */
export function useTransferEvents(shareId: string, enabled: boolean): void {
  useEffect(() => {
    if (!enabled || typeof EventSource === 'undefined') return;
    const source = new EventSource(eventsUrl(shareId));
    const downloads = useDownloads.getState();

    source.addEventListener('transfer_started', (e) => {
      const d = parse<TransferStartedEvent>(e);
      if (d) downloads.onStarted(d);
    });
    source.addEventListener('transfer_progress', (e) => {
      const d = parse<TransferProgressEvent>(e);
      if (d) downloads.onProgress(d);
    });
    source.addEventListener('transfer_finished', (e) => {
      const d = parse<TransferFinishedEvent>(e);
      if (d) downloads.onFinished(d);
    });
    source.addEventListener('warning', (e) => {
      const d = parse<WarningEvent>(e);
      if (d) useToasts.getState().show(d.message, 12_000);
    });
    source.addEventListener('share_stopped', () => {
      useUi.getState().setStopped(true);
      source.close();
    });
    return () => source.close();
  }, [shareId, enabled]);
}
