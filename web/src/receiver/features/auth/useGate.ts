import { useQueryClient } from '@tanstack/react-query';
import { useCallback, useEffect, useState } from 'react';
import type { ShareInfo } from '@shared/api/generated/ShareInfo';
import { getInfo, openSession } from '../../api/client';
import { ApiError, describeError } from '../../api/errors';
import { connectionOf, useInfo, type Connection } from '../../api/hooks';
import { useUi } from '../../app/stores';

export type Phase =
  | 'checking' // deciding what to do
  | 'password' // token known, password needed (or re-auth)
  | 'ready' // session is valid
  | 'lost' // share exists but our session is gone and we have no token
  | 'gone' // unknown, expired or stopped share
  | 'error'; // sender unreachable

export interface Gate {
  phase: Phase;
  info: ShareInfo | undefined;
  connection: Connection;
  /** Message to show on the password form / error page. */
  message: string;
  submitPassword: (password: string) => Promise<void>;
  retry: () => void;
  /** The sender signed this receiver out: back to the unlock form (or "session ended"). */
  signedOut: () => void;
}

/**
 * Reads the token from the URL fragment: `#k=<token>` or, for HTTPS shares,
 * `#k=<token>&fp=<pin>`. The `fp` part is for the `get` command and is ignored here.
 */
export function readToken(hash: string): string | null {
  const params = new URLSearchParams(hash.startsWith('#') ? hash.slice(1) : hash);
  const k = params.get('k');
  return k ? k : null;
}

/**
 * Decides whether the explorer may be shown:
 * token in the fragment → open a session (asking for a password if needed);
 * otherwise rely on an existing cookie. After login `/info` is polled to
 * notice an expired session or a stopped share.
 */
export function useGate(shareId: string): Gate {
  // Read once at load: the fragment is stripped from the URL after login.
  const [token] = useState(() => readToken(window.location.hash));
  const [phase, setPhase] = useState<Phase>('checking');
  const [message, setMessage] = useState('');
  const [attempt, setAttempt] = useState(0);
  const queryClient = useQueryClient();

  const login = useCallback(
    async (password?: string): Promise<void> => {
      if (!token) return;
      try {
        await openSession(shareId, password ? { token, password } : { token });
        // The fragment is a secret: keep it out of the address bar and history.
        if (window.location.hash) {
          window.history.replaceState(null, '', window.location.pathname + window.location.search);
        }
        // Prime the info cache so the poll sees the new session immediately.
        await queryClient.fetchQuery({
          queryKey: ['info', shareId],
          queryFn: () => getInfo(shareId),
          staleTime: 0,
        });
        setMessage('');
        setPhase('ready');
      } catch (e) {
        if (!(e instanceof ApiError)) {
          setMessage('Unexpected error');
          setPhase('error');
          return;
        }
        const k = e.app.kind;
        if (k === 'password_required') {
          setMessage('');
          setPhase('password');
        } else if (k === 'invalid_password' || k === 'rate_limited') {
          setMessage(describeError(e.app));
          setPhase('password');
        } else if (k === 'not_found') {
          setPhase('gone');
        } else {
          setMessage(describeError(e.app));
          setPhase('error');
        }
      }
    },
    [shareId, queryClient, token],
  );

  useEffect(() => {
    let cancelled = false;
    void (async () => {
      if (token) {
        await login();
        return;
      }
      try {
        const info = await getInfo(shareId);
        if (cancelled) return;
        setPhase(info.share_id ? 'ready' : 'lost');
      } catch (e) {
        if (cancelled) return;
        if (e instanceof ApiError && e.app.kind === 'not_found') setPhase('gone');
        else {
          setMessage(e instanceof ApiError ? describeError(e.app) : 'Unexpected error');
          setPhase('error');
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [shareId, login, attempt, token]);

  const polled = useInfo(shareId, phase === 'ready', token);
  const info = polled.data;

  // What the poll says about a session we thought was valid.
  const sessionGone = phase === 'ready' && info !== undefined && !info.share_id;
  const shareGone =
    phase === 'ready' && polled.error instanceof ApiError && polled.error.app.kind === 'not_found';
  let effective: Phase = phase;
  if (shareGone) effective = 'gone';
  else if (sessionGone) effective = token && info?.password_required ? 'password' : 'lost';

  const signedOut = useCallback(() => {
    useUi.getState().setEnded(null);
    setMessage('The sender changed the password. Enter the new password to continue.');
    setPhase(token ? 'password' : 'lost');
  }, [token]);

  return {
    phase: effective,
    info,
    connection: connectionOf(polled),
    message,
    submitPassword: login,
    retry: () => {
      setPhase('checking');
      setAttempt((n) => n + 1);
    },
    signedOut,
  };
}
