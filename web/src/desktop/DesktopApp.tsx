import { QueryClient, QueryClientProvider, useQuery } from '@tanstack/react-query';
import { useCallback, useEffect, useMemo, useState } from 'react';
import { AggregateSpeed, ShareList, TlsHelp, useAdmin } from '@shared/admin';
import { Button, EmptyState, Icon, ToastHost, useToasts } from '@shared/ui';
import type { ServerInfo } from '@shared/api/generated/ServerInfo';
import { useActivityToasts } from './activity';
import './desktop.css';
import { describeProblem } from './problems';
import type { DesktopClient } from './TauriAdminClient';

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

function errorText(e: unknown): string {
  return e instanceof Error ? e.message : 'Something went wrong.';
}

/** The native window: the shared admin components plus picker, drop zone and in-window toasts. */
export function DesktopApp({ client }: { client: DesktopClient }) {
  const [queryClient] = useState(makeQueryClient);
  return (
    <QueryClientProvider client={queryClient}>
      <Desktop client={client} />
      <ToastHost />
    </QueryClientProvider>
  );
}

function modeText(info: ServerInfo): string {
  return info.mode === 'https' ? 'HTTPS' : 'HTTP, unencrypted on your network';
}

function Desktop({ client }: { client: DesktopClient }) {
  const { state, actions } = useAdmin(client);
  const toast = useToasts((s) => s.show);
  const info = useQuery({ queryKey: ['admin-info'], queryFn: () => client.info() });
  const [now, setNow] = useState(() => Date.now());
  const [dragging, setDragging] = useState(false);
  const [picking, setPicking] = useState(false);

  useActivityToasts(client);

  useEffect(() => {
    const t = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(t);
  }, []);

  useEffect(() => {
    document.title = info.data ? `AlchemyDrop — ${info.data.host}` : 'AlchemyDrop';
  }, [info.data]);

  // Hover state while files are dragged over the window.
  useEffect(() => client.onDrag((d) => setDragging(d.state === 'enter')), [client]);

  // The window validates dropped paths and creates the share itself; report the outcome.
  useEffect(
    () =>
      client.onDropResult((report) => {
        setDragging(false);
        for (const problem of report.errors) toast(describeProblem(problem), 9000);
        if (report.created) toast('Sharing started.');
      }),
    [client, toast],
  );

  const share = useCallback(
    async (paths: string[]) => {
      try {
        await actions.create({ paths });
      } catch (e) {
        toast(errorText(e), 9000);
      }
    },
    [actions, toast],
  );

  const pick = useCallback(
    async (kind: 'files' | 'folders') => {
      setPicking(true);
      try {
        const paths = await client.pickPaths(kind);
        if (paths.length > 0) await share(paths);
      } catch (e) {
        toast(errorText(e), 9000);
      } finally {
        setPicking(false);
      }
    },
    [client, share, toast],
  );

  const copyLink = useCallback((url: string) => client.copyText(url), [client]);
  const openInBrowser = useCallback(
    (id: string) => {
      client.openReceiverUrl(id).catch((e: unknown) => toast(errorText(e)));
    },
    [client, toast],
  );

  const views = useMemo(
    () => state.order.flatMap((id) => (state.shares[id] ? [state.shares[id]] : [])),
    [state.order, state.shares],
  );
  const empty = state.loaded && views.length === 0;

  const pickers = (variant: 'primary' | 'default') => (
    <div className="adm-row">
      <Button
        variant={variant}
        icon="folder"
        disabled={picking}
        onClick={() => void pick('folders')}
      >
        Choose folders…
      </Button>
      <Button icon="file" disabled={picking} onClick={() => void pick('files')}>
        Choose files…
      </Button>
    </div>
  );

  return (
    <div className="adm-shell dsk-shell">
      {dragging && (
        <div className="dsk-overlay" role="status" aria-live="assertive">
          <Icon name="download" className="dsk-overlay-icon" />
          <p>Drop to share</p>
        </div>
      )}
      <header className="adm-header">
        <div>
          <h1 className="adm-title">AlchemyDrop</h1>
          {info.data && (
            <p className="adm-muted">
              {info.data.host} · {info.data.iface} ({info.data.ip}) · {modeText(info.data)}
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
        {!state.loaded && (
          <p className="adm-muted" aria-busy="true">
            Loading…
          </p>
        )}
        {empty && (
          <section className="dsk-drop" aria-label="Share files and folders">
            <Icon name="folder" className="dsk-drop-icon" />
            <EmptyState title="Drop files or folders here" action={pickers('primary')}>
              Anyone on your network gets a link and a QR code. Hidden files and shortcuts are never
              shared.
            </EmptyState>
          </section>
        )}
        {state.loaded && !empty && (
          <div className="dsk-toolbar">
            <span className="adm-muted">Drop more files here to start another share.</span>
            {pickers('default')}
          </div>
        )}
        {state.loaded && !empty && (
          <ShareList
            shares={views}
            now={now}
            qrSize={240}
            onUpdate={actions.update}
            onStop={actions.stop}
            onKick={(sid) => void actions.kick(sid)}
            onDismiss={actions.dismiss}
            loadAccessLog={(id) => client.accessLog(id, 500)}
            onCopyLink={copyLink}
            onOpenInBrowser={openInBrowser}
          />
        )}
      </main>
    </div>
  );
}
