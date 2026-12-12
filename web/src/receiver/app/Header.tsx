import { useEffect, useState } from 'react';
import type { ShareInfo } from '@shared/api/generated/ShareInfo';
import { Icon } from '@shared/ui';
import type { Connection } from '../api/hooks';
import { formatRemaining } from '../lib/format';

const LABEL: Record<Connection, string> = {
  connected: 'Connected',
  reconnecting: 'Reconnecting…',
  disconnected: 'Disconnected',
};

/** App name, sender name, connection pill and expiry countdown. */
export function Header({
  info,
  connection,
}: {
  info: ShareInfo | undefined;
  connection: Connection;
}) {
  const [now, setNow] = useState(() => Date.now());
  const expires = info?.expires_at;
  useEffect(() => {
    if (expires === undefined) return;
    const t = window.setInterval(() => setNow(Date.now()), 15_000);
    return () => window.clearInterval(t);
  }, [expires]);

  return (
    <header className="app-header">
      <div className="brand">
        <h1 className="brand-title">AlchemyDrop</h1>
        <span className="muted">
          Shared files from <b>{info?.host_name ?? '…'}</b>
        </span>
      </div>
      <div className="header-meta">
        {expires !== undefined && (
          <span className="chip" title="This share stops automatically">
            <Icon name="clock" /> {formatRemaining(expires, now)} left
          </span>
        )}
        <span className={`pill pill-${connection}`} role="status">
          <span className="dot" aria-hidden="true" /> {LABEL[connection]}
        </span>
      </div>
    </header>
  );
}
