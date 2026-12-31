import { useEffect } from 'react';
import type { TransferFinishedEvent } from '@shared/api/generated/TransferFinishedEvent';
import type { TransferProgressEvent } from '@shared/api/generated/TransferProgressEvent';
import type { TransferStartedEvent } from '@shared/api/generated/TransferStartedEvent';
import type { WarningEvent } from '@shared/api/generated/WarningEvent';
import { useToasts } from '@shared/ui';
import { eventsUrl } from '../../api/client';
import { useDownloads, useUi, type Ended } from '../../app/stores';

function parse<T>(e: Event): T | null {
  try {
    return JSON.parse((e as MessageEvent<string>).data) as T;
  } catch {
    return null;
  }
}

/**
 * Subscribes to the sender's event stream (this session only) and feeds the downloads panel.
 * `EventSource` works in plain-HTTP contexts and reconnects by itself. The sender's
 * `share_stopped`, `kicked` and `signed_out` events end the session at once (the
 * stream is closed so it does not reconnect with a dead cookie).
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
    const end = (why: Ended) => {
      useUi.getState().setEnded(why);
      source.close();
    };
    source.addEventListener('share_stopped', (e) => {
      const reason = parse<{ reason?: string }>(e)?.reason;
      end(
        reason === 'expired' ? 'expired' : reason === 'max_downloads_reached' ? 'limit' : 'stopped',
      );
    });
    source.addEventListener('kicked', () => end('kicked'));
    source.addEventListener('signed_out', () => end('signed_out'));
    return () => source.close();
  }, [shareId, enabled]);
}
