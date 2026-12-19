import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { useEffect, useState } from 'react';
import { Button, EmptyState, Skeleton, ToastHost } from '@shared/ui';
import { Explorer } from '../features/explorer/Explorer';
import { useGate } from '../features/auth/useGate';
import { UnlockForm } from '../features/auth/UnlockForm';
import { parseLocation } from '../lib/vpath';
import { Header } from './Header';
import { useUrl } from './router';
import { useUi } from './stores';

function makeClient(): QueryClient {
  return new QueryClient({
    defaultOptions: { queries: { refetchOnWindowFocus: false } },
  });
}

/** Root component: providers + route handling. */
export function App() {
  const [client] = useState(makeClient);
  return (
    <QueryClientProvider client={client}>
      <Routes />
      <ToastHost />
    </QueryClientProvider>
  );
}

function Routes() {
  const url = useUrl();
  const pathname = url.split('?')[0] ?? '';
  const { shareId, vpath } = parseLocation(pathname);

  useEffect(() => {
    document.title = shareId ? 'AlchemyDrop · Shared files' : 'AlchemyDrop';
  }, [shareId]);

  if (!shareId) return <NotFoundPage />;
  return <Share key={shareId} shareId={shareId} vpath={vpath} />;
}

function Share({ shareId, vpath }: { shareId: string; vpath: string }) {
  const gate = useGate(shareId);
  const init = useUi((s) => s.init);
  const stopped = useUi((s) => s.stopped);
  useEffect(() => init(shareId), [init, shareId]);

  switch (gate.phase) {
    case 'checking':
      return (
        <main className="center-page" aria-busy="true">
          <Skeleton width="220px" />
        </main>
      );
    case 'password':
      return <UnlockForm message={gate.message} onSubmit={gate.submitPassword} />;
    case 'gone':
      return <NotFoundPage />;
    case 'lost':
      return (
        <main className="center-page">
          <EmptyState title="Your session ended" role="alert">
            Ask the sender for a new link, then open it on this device.
          </EmptyState>
        </main>
      );
    case 'error':
      return (
        <main className="center-page">
          <EmptyState
            title="Cannot reach the sender"
            role="alert"
            action={<Button onClick={gate.retry}>Try again</Button>}
          >
            {gate.message || 'Check that you are on the same Wi-Fi as the sender.'}
          </EmptyState>
        </main>
      );
    case 'ready':
      return (
        <div className="app-shell">
          <Header info={gate.info} connection={stopped ? 'disconnected' : gate.connection} />
          <main className="app-main">
            <Explorer shareId={shareId} vpath={vpath} info={gate.info} />
          </main>
        </div>
      );
  }
}

function NotFoundPage() {
  return (
    <main className="center-page">
      <EmptyState title="Nothing here" role="status">
        The link may be wrong, expired, or the sender stopped sharing.
      </EmptyState>
    </main>
  );
}
