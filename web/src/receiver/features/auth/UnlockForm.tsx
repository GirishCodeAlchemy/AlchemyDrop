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
