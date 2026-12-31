import { useEffect, useId, useState, type FormEvent } from 'react';
import type { CreateShareRequest } from '../api/generated/CreateShareRequest';
import { Button } from '../ui';
import { EXPIRY_PRESETS } from './format';

interface Props {
  onCreate: (req: CreateShareRequest) => Promise<void>;
  /** Path completion; the browser dashboard provides it, the desktop window uses a native picker. */
  suggestPaths?: (prefix: string) => Promise<string[]>;
}

const CUSTOM = 'custom';

/** Validates the form; returns the request or a message for the user. */
export function buildRequest(input: {
  paths: string[];
  usePassword: boolean;
  password: string;
  expiry: string;
  customMinutes: string;
  maxDownloads: string;
}): CreateShareRequest | string {
  if (input.paths.length === 0) return 'Add at least one file or folder to share.';
  const req: CreateShareRequest = { paths: input.paths };
  if (input.usePassword) {
    if (input.password === '') return 'Type a password, or turn the password off.';
    req.password = input.password;
  }
  if (input.expiry === CUSTOM) {
    const minutes = Number(input.customMinutes);
    if (!Number.isInteger(minutes) || minutes < 1 || minutes > 525_600) {
      return 'The expiry must be a whole number of minutes, at least 1.';
    }
    req.expires_in_secs = minutes * 60;
  } else if (input.expiry !== '') {
    req.expires_in_secs = Number(input.expiry);
  }
  if (input.maxDownloads.trim() !== '') {
    const n = Number(input.maxDownloads);
    if (!Number.isInteger(n) || n < 1)
      return 'The download limit must be a whole number, at least 1.';
    req.max_downloads = n;
  }
  return req;
}

/** Choose what to share and with which limits. */
export function CreateShareForm({ onCreate, suggestPaths }: Props) {
  const ids = useId();
  const [paths, setPaths] = useState<string[]>([]);
  const [draft, setDraft] = useState('');
  const [suggested, setSuggested] = useState<{ prefix: string; paths: string[] }>({
    prefix: '',
    paths: [],
  });
  const [usePassword, setUsePassword] = useState(false);
  const [password, setPassword] = useState('');
  const [expiry, setExpiry] = useState('');
  const [customMinutes, setCustomMinutes] = useState('60');
  const [maxDownloads, setMaxDownloads] = useState('');
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (!suggestPaths || draft.trim() === '') return;
    let cancelled = false;
    const timer = window.setTimeout(() => {
      suggestPaths(draft)
        .then((paths) => !cancelled && setSuggested({ prefix: draft, paths }))
        .catch(() => undefined);
    }, 150);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [draft, suggestPaths]);
  const suggestions = suggested.prefix === draft ? suggested.paths : [];

  const addDraft = (): string[] => {
    const p = draft.trim();
    if (p === '' || paths.includes(p)) {
      setDraft('');
      return paths;
    }
    const next = [...paths, p];
    setPaths(next);
    setDraft('');
    return next;
  };

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    const all = addDraft();
    const built = buildRequest({
      paths: all,
      usePassword,
      password,
      expiry,
      customMinutes,
      maxDownloads,
    });
    if (typeof built === 'string') {
      setError(built);
      return;
    }
    setError('');
    setBusy(true);
    try {
      await onCreate(built);
      setPaths([]);
      setPassword('');
      setUsePassword(false);
      setExpiry('');
      setMaxDownloads('');
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Could not start sharing.');
    } finally {
      setBusy(false);
    }
  };

  return (
    <form className="adm-form" onSubmit={(e) => void submit(e)} noValidate aria-label="Share files">
      <div className="adm-field">
        <label htmlFor={`${ids}-path`}>File or folder path</label>
        <div className="adm-row">
          <input
            id={`${ids}-path`}
            type="text"
            value={draft}
            list={`${ids}-suggest`}
            placeholder="~/Documents/Project"
            autoComplete="off"
            spellCheck={false}
            onChange={(e) => setDraft(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') {
                e.preventDefault();
                addDraft();
              }
            }}
          />
          <Button onClick={addDraft} disabled={draft.trim() === ''}>
            Add
          </Button>
        </div>
        <datalist id={`${ids}-suggest`}>
          {suggestions.map((s) => (
            <option key={s} value={s} />
          ))}
        </datalist>
        {paths.length > 0 && (
          <ul className="adm-chips" aria-label="Items to share">
            {paths.map((p) => (
              <li key={p} className="adm-chip">
                <span>{p}</span>
                <button
                  type="button"
                  className="adm-chip-x"
                  aria-label={`Remove ${p}`}
                  onClick={() => setPaths(paths.filter((x) => x !== p))}
                >
                  ×
                </button>
              </li>
            ))}
          </ul>
        )}
      </div>

      <div className="adm-field">
        <label className="adm-inline">
          <input
            type="checkbox"
            checked={usePassword}
            onChange={(e) => setUsePassword(e.target.checked)}
          />
          Require a password
        </label>
        {usePassword && (
          <>
            <label htmlFor={`${ids}-pw`} className="sr-only">
              Password
            </label>
            <input
              id={`${ids}-pw`}
              type="password"
              value={password}
              autoComplete="new-password"
              placeholder="Password for receivers"
              onChange={(e) => setPassword(e.target.value)}
            />
          </>
        )}
      </div>

      <div className="adm-field">
        <label htmlFor={`${ids}-exp`}>Stop sharing after</label>
        <div className="adm-row">
          <select id={`${ids}-exp`} value={expiry} onChange={(e) => setExpiry(e.target.value)}>
            {EXPIRY_PRESETS.map((p) => (
              <option key={p.label} value={p.secs === null ? '' : String(p.secs)}>
                {p.label}
              </option>
            ))}
            <option value={CUSTOM}>Custom…</option>
          </select>
          {expiry === CUSTOM && (
            <label className="adm-inline">
              <input
                type="number"
                min={1}
                value={customMinutes}
                aria-label="Custom expiry in minutes"
                onChange={(e) => setCustomMinutes(e.target.value)}
              />
              minutes
            </label>
          )}
        </div>
      </div>

      <div className="adm-field">
        <label htmlFor={`${ids}-max`}>Download limit (optional)</label>
        <input
          id={`${ids}-max`}
          type="number"
          min={1}
          value={maxDownloads}
          placeholder="Unlimited"
          onChange={(e) => setMaxDownloads(e.target.value)}
        />
      </div>

      {error && (
        <p role="alert" className="adm-error">
          {error}
        </p>
      )}
      <Button type="submit" variant="primary" disabled={busy}>
        {busy ? 'Starting…' : 'Start sharing'}
      </Button>
    </form>
  );
}
