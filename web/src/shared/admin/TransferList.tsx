import type { SessionInfo } from '../api/generated/SessionInfo';
import type { TransferInfo } from '../api/generated/TransferInfo';
import { formatBytes, formatEta, formatRate, percent } from './format';

interface Props {
  transfers: readonly TransferInfo[];
  sessions: readonly SessionInfo[];
}

/** Live downloads with a progress bar, speed and ETA each. */
export function TransferList({ transfers, sessions }: Props) {
  if (transfers.length === 0) return <p className="adm-muted">No downloads in progress.</p>;
  return (
    <ul className="adm-transfers" aria-label="Downloads in progress">
      {transfers.map((t) => {
        const who = sessions.find((s) => s.id === t.session)?.ip ?? 'a receiver';
        const pct = percent(t.sent, t.total);
        return (
          <li key={t.id} className="adm-transfer">
            <div className="adm-transfer-head">
              <span className="adm-transfer-name">{t.label}</span>
              <span className="adm-muted">to {who}</span>
            </div>
            <progress
              max={t.total ?? undefined}
              value={t.total === undefined ? undefined : t.sent}
              aria-label={`Progress of ${t.label}`}
            />
            <div className="adm-transfer-meta adm-muted">
              <span>
                {pct === undefined
                  ? formatBytes(t.sent)
                  : `${pct}% · ${formatBytes(t.sent)} of ${formatBytes(t.total ?? 0)}`}
              </span>
              <span>{formatRate(t.rate_bps)}</span>
              <span>{formatEta(t.sent, t.total, t.rate_bps)}</span>
            </div>
          </li>
        );
      })}
    </ul>
  );
}
