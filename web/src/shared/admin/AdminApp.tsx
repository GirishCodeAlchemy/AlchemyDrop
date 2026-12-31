import { QueryClient, QueryClientProvider, useQuery } from '@tanstack/react-query';
import { useEffect, useMemo, useState } from 'react';
import { ToastHost } from '../ui';
import './admin.css';
import { AggregateSpeed } from './AggregateSpeed';
import type { AdminClient } from './client';
import { CreateShareForm } from './CreateShareForm';
import { ShareList } from './ShareList';
import { TlsHelp } from './TlsHelp';
import { useAdmin } from './useAdmin';

const CONNECTION_LABEL = {
  open: 'Connected',
  reconnecting: 'Reconnecting…',
  closed: 'Disconnected',
} as const;

function makeQueryClient(): QueryClient {
  return new QueryClient({
    defaultOptions: { queries: { refetchOnWindowFocus: false, retry: false } },
  });
}

/** The whole sender dashboard. It only needs an [`AdminClient`], so the browser page and the desktop window share it. */
export function AdminApp({ client }: { client: AdminClient }) {
  const [queryClient] = useState(makeQueryClient);
  return (
    <QueryClientProvider client={queryClient}>
      <Dashboard client={client} />
      <ToastHost />
    </QueryClientProvider>
  );
}

function Dashboard({ client }: { client: AdminClient }) {
  const { state, actions } = useAdmin(client);
  const info = useQuery({ queryKey: ['admin-info'], queryFn: () => client.info() });
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const t = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(t);
  }, []);
  useEffect(() => {
    document.title = 'AlchemyDrop · Dashboard';
  }, []);

  const views = useMemo(
    () => state.order.flatMap((id) => (state.shares[id] ? [state.shares[id]] : [])),
    [state.order, state.shares],
  );
  const suggest = client.suggestPaths?.bind(client);

  return (
    <div className="adm-shell">
      <header className="adm-header">
        <div>
          <h1 className="adm-title">AlchemyDrop</h1>
          {info.data && (
            <p className="adm-muted">
              {info.data.host} · {info.data.iface} ({info.data.ip}) ·{' '}
              {info.data.mode === 'https' ? 'HTTPS' : 'HTTP, unencrypted on your network'}
            </p>
          )}
          {info.data?.mode === 'https' && info.data.tls_fingerprint && (
            <TlsHelp fingerprint={info.data.tls_fingerprint} />
          )}
        </div>
        <div className="adm-header-meta">
          <AggregateSpeed bps={state.aggregateBps} />
          <span className={`adm-pill adm-pill-${state.connection}`} role="status">
            <span className="adm-dot" aria-hidden="true" /> {CONNECTION_LABEL[state.connection]}
          </span>
        </div>
      </header>
      <main className="adm-main">
        <section aria-labelledby="share-heading" className="adm-card">
          <h2 id="share-heading" className="adm-card-title">
            Share files
          </h2>
          <CreateShareForm onCreate={actions.create} suggestPaths={suggest} />
        </section>
        {state.loaded ? (
          <ShareList
            shares={views}
            now={now}
            onUpdate={actions.update}
            onStop={actions.stop}
            onKick={(sid) => void actions.kick(sid)}
            onDismiss={actions.dismiss}
            loadAccessLog={(id) => client.accessLog(id, 500)}
          />
        ) : (
          <p className="adm-muted" aria-busy="true">
            Loading…
          </p>
        )}
      </main>
    </div>
  );
}
