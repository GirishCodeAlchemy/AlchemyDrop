import { useCallback, useEffect, useMemo, useReducer, useRef } from 'react';
import type { CreateShareRequest } from '../api/generated/CreateShareRequest';
import type { ShareSettingsPatch } from '../api/generated/ShareSettingsPatch';
import { useToasts } from '../ui';
import type { AdminClient } from './client';
import { initialState, reducer, type AdminState } from './state';

/** How often every share is re-read, to correct anything an event could not carry. */
export const REFRESH_MS = 3000;

export interface AdminActions {
  create: (req: CreateShareRequest) => Promise<void>;
  update: (id: string, patch: ShareSettingsPatch) => Promise<boolean>;
  stop: (id: string) => Promise<void>;
  kick: (sessionId: string) => Promise<void>;
  dismiss: (id: string) => void;
}

function message(e: unknown): string {
  return e instanceof Error ? e.message : 'Something went wrong.';
}

/** Loads the shares, keeps them live from the event stream, and wraps the actions. */
export function useAdmin(client: AdminClient): { state: AdminState; actions: AdminActions } {
  const [state, dispatch] = useReducer(reducer, initialState);
  const toast = useToasts((s) => s.show);
  const alive = useRef(true);

  const refresh = useCallback(async () => {
    try {
      const list = await client.listShares();
      const statuses = await Promise.all(list.map((s) => client.status(s.id)));
      if (alive.current) dispatch({ type: 'loaded', statuses });
    } catch {
      // The connection pill shows the failure; the next refresh retries.
    }
  }, [client]);

  useEffect(() => {
    alive.current = true;
    void refresh();
    const unsubscribe = client.subscribe(
      (event) => {
        if (event.type === 'resync') {
          void refresh();
        } else if (event.type === 'share_created') {
          client
            .status(event.share.id)
            .then((status) => alive.current && dispatch({ type: 'status', status }))
            .catch(() => undefined);
        } else {
          if (event.type === 'warning') toast(event.message, 12_000);
          dispatch({ type: 'event', event });
        }
      },
      (s) => {
        dispatch({ type: 'connection', state: s });
        if (s === 'open') void refresh();
      },
    );
    const timer = window.setInterval(() => void refresh(), REFRESH_MS);
    return () => {
      alive.current = false;
      window.clearInterval(timer);
      unsubscribe();
    };
  }, [client, refresh, toast]);

  const actions = useMemo<AdminActions>(
    () => ({
      create: async (req) => {
        const created = await client.createShare(req);
        dispatch({ type: 'status', status: await client.status(created.id) });
      },
      update: async (id, patch) => {
        try {
          dispatch({ type: 'status', status: await client.updateShare(id, patch) });
          return true;
        } catch (e) {
          toast(message(e));
          return false;
        }
      },
      stop: async (id) => {
        try {
          await client.stopShare(id);
        } catch (e) {
          toast(message(e));
        }
      },
      kick: async (sessionId) => {
        try {
          await client.kick(sessionId);
          toast('Receiver disconnected.');
        } catch (e) {
          toast(message(e));
        }
      },
      dismiss: (id) => dispatch({ type: 'dismiss', id }),
    }),
    [client, toast],
  );

  return { state, actions };
}
