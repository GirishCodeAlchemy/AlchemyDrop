import { useVirtualizer } from '@tanstack/react-virtual';
import { useMemo, useRef, useState } from 'react';
import type { AccessAction } from '../api/generated/AccessAction';
import type { AccessLogEntry } from '../api/generated/AccessLogEntry';
import { formatBytes, formatClock } from './format';

const ACTIONS: readonly { value: AccessAction; label: string }[] = [
  { value: 'session_opened', label: 'Sign-ins' },
  { value: 'password_failed', label: 'Wrong passwords' },
  { value: 'list', label: 'Folder listings' },
  { value: 'download', label: 'Downloads' },
  { value: 'zip_download', label: 'ZIP downloads' },
  { value: 'preview', label: 'Previews' },
  { value: 'kicked', label: 'Kicks' },
];

const LABEL: Record<AccessAction, string> = Object.fromEntries(
  ACTIONS.map((a) => [a.value, a.label]),
) as Record<AccessAction, string>;

const ROW_HEIGHT = 34;

interface Props {
  entries: readonly AccessLogEntry[];
}

/** Virtualized access log (newest first) with an action filter. */
export function AccessLogTable({ entries }: Props) {
  const [filter, setFilter] = useState<AccessAction | ''>('');
  const parent = useRef<HTMLDivElement>(null);
  const rows = useMemo(
    () => entries.filter((e) => filter === '' || e.action === filter),
    [entries, filter],
  );
  // eslint-disable-next-line react-hooks/incompatible-library
  const virtual = useVirtualizer({
    count: rows.length,
    getScrollElement: () => parent.current,
    estimateSize: () => ROW_HEIGHT,
    overscan: 8,
  });

  return (
    <div className="adm-log">
      <label className="adm-inline">
        Show
        <select value={filter} onChange={(e) => setFilter(e.target.value as AccessAction | '')}>
          <option value="">Everything</option>
          {ACTIONS.map((a) => (
            <option key={a.value} value={a.value}>
              {a.label}
            </option>
          ))}
        </select>
      </label>
      <div role="table" aria-label="Access log" aria-rowcount={rows.length + 1}>
        <div role="row" className="adm-log-row adm-log-head">
          {['Time', 'Address', 'Client', 'What', 'Path', 'Size', 'Result'].map((h) => (
            <span key={h} role="columnheader">
              {h}
            </span>
          ))}
        </div>
        <div ref={parent} className="adm-log-scroll" tabIndex={0} aria-label="Access log entries">
          {rows.length === 0 ? (
            <p className="adm-muted adm-log-empty">Nothing here yet.</p>
          ) : (
            <div style={{ height: virtual.getTotalSize(), position: 'relative' }} role="rowgroup">
              {virtual.getVirtualItems().map((item) => {
                const e = rows[item.index];
                if (!e) return null;
                return (
                  <div
                    key={item.key}
                    role="row"
                    aria-rowindex={item.index + 2}
                    className="adm-log-row"
                    style={{
                      position: 'absolute',
                      top: 0,
                      left: 0,
                      right: 0,
                      height: ROW_HEIGHT,
                      transform: `translateY(${item.start}px)`,
                    }}
                  >
                    <span role="cell">{formatClock(e.ts)}</span>
                    <span role="cell">{e.ip}</span>
                    <span role="cell">{e.user_agent}</span>
                    <span role="cell">{LABEL[e.action]}</span>
                    <span role="cell" className="adm-log-path" title={e.vpath}>
                      {e.vpath ?? '—'}
                    </span>
                    <span role="cell">{e.bytes === undefined ? '—' : formatBytes(e.bytes)}</span>
                    <span role="cell">{e.outcome.replace('_', ' ')}</span>
                  </div>
                );
              })}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
