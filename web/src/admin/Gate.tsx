import { useEffect, useMemo, useState } from 'react';
import { AdminApp, AdminApiError } from '@shared/admin';
import { EmptyState } from '@shared/ui';
import { HttpAdminClient } from './HttpAdminClient';

/** Reads `#t=<token>` from the dashboard link. */
export function readAdminToken(hash: string): string | null {
  const m = /^#t=(.+)$/.exec(hash);
  if (!m?.[1]) return null;
  try {
    return decodeURIComponent(m[1]);
  } catch {
    return null;
  }
}

type Phase = 'checking' | 'ready' | 'denied' | 'error';

/**
 * Signs in with the token in the address (then removes it from the address
 * bar and history), or relies on the cookie from an earlier visit.
 */
export function Gate({ client: given }: { client?: HttpAdminClient }) {
  const client = useMemo(() => given ?? new HttpAdminClient(), [given]);
  const [phase, setPhase] = useState<Phase>('checking');
  const [message, setMessage] = useState('');

  useEffect(() => {
    let cancelled = false;
    void (async () => {
      try {
        const token = readAdminToken(window.location.hash);
        if (token) {
          await client.signIn(token);
          window.history.replaceState(null, '', window.location.pathname + window.location.search);
        }
        await client.info();
        if (!cancelled) setPhase('ready');
      } catch (e) {
        if (cancelled) return;
        if (e instanceof AdminApiError && (e.status === 401 || e.status === 403))
          setPhase('denied');
        else {
          setMessage(e instanceof Error ? e.message : 'Unexpected error');
          setPhase('error');
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [client]);

  switch (phase) {
    case 'checking':
      return (
        <main className="center-page" aria-busy="true">
          <p>Opening the dashboard…</p>
        </main>
      );
    case 'denied':
      return (
        <main className="center-page">
          <EmptyState title="Open the dashboard from AlchemyDrop" role="alert">
            This page needs the access key from the address AlchemyDrop printed (or press b in the
            terminal window to open it).
          </EmptyState>
        </main>
      );
    case 'error':
      return (
        <main className="center-page">
          <EmptyState title="Cannot reach AlchemyDrop" role="alert">
            {message}
          </EmptyState>
        </main>
      );
    case 'ready':
      return <AdminApp client={client} />;
  }
}
