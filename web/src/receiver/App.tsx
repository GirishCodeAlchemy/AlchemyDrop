import { useCallback, useEffect, useRef, useState } from 'react';
import type { EntryDto } from '@shared/api/generated/EntryDto';
import {
  ApiError,
  fileUrl,
  listDir,
  openSession,
  parentPath,
  shareIdFromPath,
  tokenFromHash,
} from './api';

type Phase = 'loading' | 'password' | 'ready' | 'not_found' | 'error';

/** Minimal M1 receiver: unlock, flat listing, download links. M2 replaces it. */
export function App() {
  const shareId = shareIdFromPath(window.location.pathname);
  const token = useRef<string | null>(tokenFromHash(window.location.hash));
  const [phase, setPhase] = useState<Phase>(shareId ? 'loading' : 'not_found');
  const [message, setMessage] = useState('');
  const [path, setPath] = useState('');
  const [entries, setEntries] = useState<EntryDto[]>([]);
  const [cursor, setCursor] = useState<string | undefined>();
  const [password, setPassword] = useState('');

  const load = useCallback(
    async (dir: string, next?: string) => {
      if (!shareId) return;
      try {
        const page = await listDir(shareId, dir, next);
        setPath(page.path);
        setEntries((prev) => (next ? [...prev, ...page.entries] : page.entries));
        setCursor(page.next_cursor ?? undefined);
        setPhase('ready');
      } catch (e) {
        if (e instanceof ApiError && e.status === 404) setPhase('not_found');
        else {
          setMessage(e instanceof Error ? e.message : 'unexpected error');
          setPhase('error');
        }
      }
    },
    [shareId],
  );

  const unlock = useCallback(
    async (pw?: string) => {
      if (!shareId || !token.current) return;
      try {
        await openSession(shareId, { token: token.current, password: pw });
        // The fragment is no longer needed; keep it out of history and the address bar.
        window.history.replaceState(null, '', window.location.pathname);
        token.current = null;
        await load('');
      } catch (e) {
        if (e instanceof ApiError && e.code === 'password_required') {
          setPhase('password');
        } else if (e instanceof ApiError && e.code === 'invalid_password') {
          setMessage('Wrong password');
          setPhase('password');
        } else if (e instanceof ApiError && e.status === 429) {
          setMessage('Too many attempts. Wait a minute and try again.');
          setPhase('password');
        } else if (e instanceof ApiError && e.status === 404) {
          setPhase('not_found');
        } else {
          setMessage(e instanceof Error ? e.message : 'unexpected error');
          setPhase('error');
        }
      }
    },
    [shareId, load],
  );

  useEffect(() => {
    if (!shareId) return;
    // No fragment: maybe a session cookie already exists (page reload).
    void (token.current ? unlock() : load(''));
  }, [shareId, unlock, load]);

  if (phase === 'loading') return <p role="status">Loading…</p>;
  if (phase === 'not_found') {
    return (
      <main>
        <h1>AlchemyDrop</h1>
        <p>Nothing here. The link may be wrong, expired, or the share was stopped.</p>
      </main>
    );
  }
  if (phase === 'error') {
    return (
      <main>
        <h1>AlchemyDrop</h1>
        <p role="alert">{message}</p>
      </main>
    );
  }
  if (phase === 'password') {
    return (
      <main>
        <h1>AlchemyDrop</h1>
        <form
          onSubmit={(e) => {
            e.preventDefault();
            void unlock(password);
          }}
        >
          <label>
            Password
            <input
              type="password"
              value={password}
              autoComplete="off"
              onChange={(e) => setPassword(e.target.value)}
            />
          </label>
          <button type="submit">Unlock</button>
          {message && <p role="alert">{message}</p>}
        </form>
      </main>
    );
  }

  return (
    <main>
      <h1>AlchemyDrop</h1>
      <p>/{path}</p>
      <ul>
        {path !== '' && (
          <li>
            <button type="button" onClick={() => void load(parentPath(path))}>
              ..
            </button>
          </li>
        )}
        {entries.map((entry) => (
          <li key={entry.vpath}>
            {entry.kind === 'dir' ? (
              <button type="button" onClick={() => void load(entry.vpath)}>
                📁 {entry.name}
              </button>
            ) : (
              <a href={shareId ? fileUrl(shareId, entry.vpath) : '#'} download>
                📄 {entry.name}
              </a>
            )}
          </li>
        ))}
      </ul>
      {cursor && (
        <button type="button" onClick={() => void load(path, cursor)}>
          Load more
        </button>
      )}
    </main>
  );
}
