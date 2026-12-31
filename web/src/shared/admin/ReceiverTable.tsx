import type { SessionInfo } from '../api/generated/SessionInfo';
import type { TransferInfo } from '../api/generated/TransferInfo';
import { Button } from '../ui';
import { formatBytes, formatRate, formatSpan } from './format';
import { sessionBytes, sessionRate } from './state';

interface Props {
  sessions: readonly SessionInfo[];
  transfers: readonly TransferInfo[];
  now: number;
  onKick: (sessionId: string) => void;
}

/** Connected receivers with what each is downloading, and a Kick button. */
export function ReceiverTable({ sessions, transfers, now, onKick }: Props) {
  if (sessions.length === 0) {
    return <p className="adm-muted">Waiting for receivers: open the link on another device.</p>;
  }
  return (
    <table className="adm-table">
      <caption className="sr-only">Connected receivers</caption>
      <thead>
        <tr>
          <th scope="col">Address</th>
          <th scope="col">Client</th>
          <th scope="col">Connected</th>
          <th scope="col">Downloading</th>
          <th scope="col">Speed</th>
          <th scope="col">Total</th>
          <th scope="col">
            <span className="sr-only">Actions</span>
          </th>
        </tr>
      </thead>
      <tbody>
        {sessions.map((s) => {
          const mine = transfers.filter((t) => t.session === s.id);
          const rate = sessionRate(s, transfers);
          return (
            <tr key={s.id}>
              <td data-label="Address">{s.ip}</td>
              <td data-label="Client">{s.user_agent}</td>
              <td data-label="Connected">{formatSpan(now - s.connected_at)}</td>
              <td data-label="Downloading">
                {mine.length ? mine.map((t) => t.label).join(', ') : '—'}
              </td>
              <td data-label="Speed">{rate > 0 ? formatRate(rate) : '—'}</td>
              <td data-label="Total">{formatBytes(sessionBytes(s, transfers))}</td>
              <td>
                <Button aria-label={`Kick ${s.ip}`} onClick={() => onKick(s.id)}>
                  Kick
                </Button>
              </td>
            </tr>
          );
        })}
      </tbody>
    </table>
  );
}
