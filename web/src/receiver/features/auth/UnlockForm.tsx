import { useState } from 'react';
import { Button, Icon } from '@shared/ui';

interface UnlockFormProps {
  message: string;
  onSubmit: (password: string) => Promise<void>;
}

/** Password prompt shown when the share requires one. */
export function UnlockForm({ message, onSubmit }: UnlockFormProps) {
  const [password, setPassword] = useState('');
  const [busy, setBusy] = useState(false);
  return (
    <main className="center-page">
      <form
        className="unlock"
        onSubmit={(e) => {
          e.preventDefault();
          setBusy(true);
          void onSubmit(password).finally(() => setBusy(false));
        }}
      >
        <h1>
          <Icon name="lock" /> This share is protected
        </h1>
        <p className="muted">Enter the password the sender gave you.</p>
        {window.location.protocol === 'https:' && (
          <p className="muted">
            This share uses an encrypted connection with a certificate made by the sender. If your
            browser warned about it, that is expected: ask the sender to read you the fingerprint
            from their screen and compare it before you continue.
          </p>
        )}
        <label className="field">
          <span>Password</span>
          <input
            type="password"
            value={password}
            autoComplete="off"
            autoFocus
            onChange={(e) => setPassword(e.target.value)}
          />
        </label>
        {message && (
          <p role="alert" className="error-text">
            {message}
          </p>
        )}
        <Button type="submit" variant="primary" disabled={busy || password === ''}>
          Unlock
        </Button>
      </form>
    </main>
  );
}
