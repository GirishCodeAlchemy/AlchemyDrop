import { useQuery } from '@tanstack/react-query';
import { useRef, useState } from 'react';
import type { AccessLogEntry } from '../api/generated/AccessLogEntry';
import type { ShareSettingsPatch } from '../api/generated/ShareSettingsPatch';
import type { StopReason } from '../api/generated/StopReason';
import { Button, useToasts } from '../ui';
import { AccessLogTable } from './AccessLogTable';
import { copyFromInput } from './copy';
import { EXPIRY_PRESETS, expiryText, formatBytes } from './format';
import { ReceiverTable } from './ReceiverTable';
import type { ShareView } from './state';
import { TransferList } from './TransferList';

export interface ShareCardProps {
  view: ShareView;
  now: number;
  onUpdate: (id: string, patch: ShareSettingsPatch) => Promise<boolean>;
  onStop: (id: string) => Promise<void> | void;
  onKick: (sessionId: string) => void;
  onDismiss: (id: string) => void;
  loadAccessLog: (id: string) => Promise<AccessLogEntry[]>;
  /** Native copy (the desktop window). Without it the link is copied from the input. */
  onCopyLink?: (url: string) => Promise<boolean>;
  /** Shows an "Open in browser" button (the desktop window, for self-testing). */
  onOpenInBrowser?: (id: string) => void;
  /** Edge of the QR code in pixels (default 160). */
  qrSize?: number;
}

const ENDED: Record<StopReason, string> = {
  user: 'This share was stopped.',
  expired: 'This share expired.',
  max_downloads_reached: 'The download limit was reached, so this share ended.',
  shutdown: 'AlchemyDrop is shutting down.',
};

/** One share: link and QR, settings, receivers, transfers and the access log. */
export function ShareCard({
  view,
  now,
  onUpdate,
  onStop,
  onKick,
  onDismiss,
  loadAccessLog,
  onCopyLink,
  onOpenInBrowser,
  qrSize = 160,
}: ShareCardProps) {
  const { status, ended } = view;
  const { summary } = status;
  const toast = useToasts((s) => s.show);
  const urlInput = useRef<HTMLInputElement>(null);
  const [confirmStop, setConfirmStop] = useState(false);
  const [logOpen, setLogOpen] = useState(false);
  const title = summary.label ?? summary.roots.map((r) => r.alias).join(', ');

  const copy = () => {
    if (onCopyLink) {
      void onCopyLink(summary.url).then((ok) =>
        toast(ok ? 'Link copied.' : 'Could not copy the link. Select it and press Cmd/Ctrl+C.'),
      );
      return;
    }
    toast(
      copyFromInput(urlInput.current)
        ? 'Link copied.'
        : 'Press Ctrl+C (Cmd+C on a Mac) to copy the selected link.',
    );
  };

  const requestStop = () => {
    if (status.transfers.length > 0) setConfirmStop(true);
    else void onStop(summary.id);
  };

  return (
    <section className="adm-card" aria-label={`Share ${title}`}>
      <header className="adm-card-head">
        <div>
          <h2 className="adm-card-title">{title}</h2>
          <p className="adm-muted">
            {summary.roots.length} item{summary.roots.length === 1 ? '' : 's'} · {summary.receivers}{' '}
            receiver{summary.receivers === 1 ? '' : 's'} · {formatBytes(summary.bytes_sent)} sent
          </p>
        </div>
        {ended ? (
          <Button onClick={() => onDismiss(summary.id)}>Dismiss</Button>
        ) : (
          <Button variant="danger" icon="stop" onClick={requestStop}>
            Stop sharing
          </Button>
        )}
      </header>

      {ended && (
        <p role="status" className="adm-ended">
          {ENDED[ended]}
        </p>
      )}

      {confirmStop && !ended && (
        <div role="alertdialog" aria-label="Confirm stop" className="adm-confirm">
          <p>
            {status.transfers.length} download{status.transfers.length === 1 ? ' is' : 's are'} in
            progress and will be cut.
          </p>
          <div className="adm-row">
            <Button
              variant="danger"
              onClick={() => {
                setConfirmStop(false);
                void onStop(summary.id);
              }}
            >
              Yes, stop sharing
            </Button>
            <Button onClick={() => setConfirmStop(false)}>Keep sharing</Button>
          </div>
        </div>
      )}

      {!ended && (
        <div className="adm-link">
          <div className="adm-link-main">
            <label htmlFor={`url-${summary.id}`}>Share link</label>
            <div className="adm-row">
              <input
                id={`url-${summary.id}`}
                ref={urlInput}
                className="adm-url"
                readOnly
                value={summary.url}
                onFocus={(e) => e.currentTarget.select()}
              />
              <Button icon="copy" onClick={copy}>
                Copy link
              </Button>
              {onOpenInBrowser && (
                <Button icon="forward" onClick={() => onOpenInBrowser(summary.id)}>
                  Open in browser
                </Button>
              )}
            </div>
            <p className="adm-muted">
              Anyone on your network with this link can download. It stops working when you stop
              sharing.
            </p>
          </div>
          {status.qr_svg && (
            <img
              className="adm-qr"
              alt="QR code for the share link"
              width={qrSize}
              height={qrSize}
              src={`data:image/svg+xml;utf8,${encodeURIComponent(status.qr_svg)}`}
            />
          )}
        </div>
      )}

      <ul className="adm-roots" aria-label="Shared items">
        {summary.roots.map((r) => (
          <li key={r.path}>
            <b>{r.alias}</b> <span className="adm-muted">{r.path}</span>
          </li>
        ))}
      </ul>

      {!ended && <Settings view={view} now={now} onUpdate={onUpdate} />}

      <h3 className="adm-h3">Receivers</h3>
      <ReceiverTable
        sessions={status.sessions}
        transfers={status.transfers}
        now={now}
        onKick={onKick}
      />

      <h3 className="adm-h3">Downloads</h3>
      <TransferList transfers={status.transfers} sessions={status.sessions} />

      <details
        className="adm-details"
        onToggle={(e) => setLogOpen((e.currentTarget as HTMLDetailsElement).open)}
      >
        <summary>Access log</summary>
        {logOpen && <AccessLog id={summary.id} load={loadAccessLog} live={!ended} />}
      </details>
    </section>
  );
}

function AccessLog({
  id,
  load,
  live,
}: {
  id: string;
  load: (id: string) => Promise<AccessLogEntry[]>;
  live: boolean;
}) {
  const query = useQuery({
    queryKey: ['access-log', id],
    queryFn: () => load(id),
    refetchInterval: live ? 3000 : false,
  });
  if (query.isError) return <p className="adm-error">Could not load the access log.</p>;
  return <AccessLogTable entries={query.data ?? []} />;
}

function Settings({ view, now, onUpdate }: Pick<ShareCardProps, 'view' | 'now' | 'onUpdate'>) {
  const { summary, sessions } = view.status;
  const [editing, setEditing] = useState<'password' | null>(null);
  const [password, setPassword] = useState('');
  const [signOut, setSignOut] = useState(false);
  const [expiry, setExpiry] = useState('');
  const [limit, setLimit] = useState(
    summary.max_downloads === undefined ? '' : String(summary.max_downloads),
  );
  const [limitError, setLimitError] = useState('');
  const id = summary.id;

  const applyPassword = async (value: string | null) => {
    const ok = await onUpdate(id, { password: value, sign_out_receivers: signOut });
    if (ok) {
      setEditing(null);
      setPassword('');
      setSignOut(false);
    }
  };

  return (
    <dl className="adm-settings">
      <div className="adm-setting">
        <dt>Password</dt>
        <dd>
          {summary.password_set ? 'Required' : 'None (the link is the secret)'}
          {editing === null && (
            <span className="adm-row">
              <Button onClick={() => setEditing('password')}>
                {summary.password_set ? 'Change password' : 'Set password'}
              </Button>
              {summary.password_set && (
                <Button onClick={() => void onUpdate(id, { password: null })}>
                  Remove password
                </Button>
              )}
            </span>
          )}
          {editing === 'password' && (
            <form
              className="adm-inline-form"
              onSubmit={(e) => {
                e.preventDefault();
                if (password !== '') void applyPassword(password);
              }}
            >
              <label htmlFor={`pw-${id}`} className="sr-only">
                New password
              </label>
              <input
                id={`pw-${id}`}
                type="password"
                value={password}
                placeholder="New password"
                autoComplete="new-password"
                onChange={(e) => setPassword(e.target.value)}
              />
              {sessions.length > 0 && (
                <label className="adm-inline">
                  <input
                    type="checkbox"
                    checked={signOut}
                    onChange={(e) => setSignOut(e.target.checked)}
                  />
                  Also sign out current receivers
                </label>
              )}
              <p className="adm-muted">
                Receivers who are already connected stay connected unless you sign them out.
              </p>
              <div className="adm-row">
                <Button type="submit" variant="primary" disabled={password === ''}>
                  Apply
                </Button>
                <Button onClick={() => setEditing(null)}>Cancel</Button>
              </div>
            </form>
          )}
        </dd>
      </div>

      <div className="adm-setting">
        <dt>Expiry</dt>
        <dd>
          {expiryText(summary.expires_at, now)}
          <span className="adm-row">
            <label htmlFor={`exp-${id}`} className="sr-only">
              Change expiry
            </label>
            <select id={`exp-${id}`} value={expiry} onChange={(e) => setExpiry(e.target.value)}>
              <option value="" disabled>
                Change expiry…
              </option>
              {EXPIRY_PRESETS.map((p) => (
                <option key={p.label} value={p.secs === null ? 'never' : String(p.secs)}>
                  {p.label}
                </option>
              ))}
            </select>
            <Button
              disabled={expiry === ''}
              onClick={async () => {
                const secs = expiry === 'never' ? null : Number(expiry);
                if (await onUpdate(id, { expires_in_secs: secs })) setExpiry('');
              }}
            >
              Set expiry
            </Button>
          </span>
        </dd>
      </div>

      <div className="adm-setting">
        <dt>Download limit</dt>
        <dd>
          {summary.max_downloads === undefined
            ? `No limit (${summary.downloads_completed} completed)`
            : `${summary.downloads_completed} of ${summary.max_downloads} completed`}
          <span className="adm-row">
            <label htmlFor={`max-${id}`} className="sr-only">
              Download limit
            </label>
            <input
              id={`max-${id}`}
              type="number"
              min={1}
              value={limit}
              placeholder="Unlimited"
              onChange={(e) => {
                setLimit(e.target.value);
                setLimitError('');
              }}
            />
            <Button
              onClick={() => {
                const text = limit.trim();
                const n = Number(text);
                if (text !== '' && (!Number.isInteger(n) || n < 1)) {
                  setLimitError('Use a whole number, at least 1, or leave empty for no limit.');
                  return;
                }
                void onUpdate(id, { max_downloads: text === '' ? null : n });
              }}
            >
              Set limit
            </Button>
          </span>
          {limitError && (
            <span role="alert" className="adm-error">
              {limitError}
            </span>
          )}
        </dd>
      </div>
    </dl>
  );
}
