import { useEffect, useState } from 'react';
import { Button, Icon } from '@shared/ui';
import type { SearchScope } from '../../app/stores';

const DEBOUNCE_MS = 200;

interface SearchBarProps {
  text: string;
  scope: SearchScope;
  onText: (t: string) => void;
  onScope: (s: SearchScope) => void;
}

/** Search box with a 200 ms debounce and a This-folder / Everywhere toggle. */
export function SearchBar({ text, scope, onText, onScope }: SearchBarProps) {
  const [local, setLocal] = useState(text);
  const [seen, setSeen] = useState(text);

  // Follow external resets (e.g. a search result was opened) without an effect.
  if (seen !== text) {
    setSeen(text);
    setLocal(text);
  }

  useEffect(() => {
    if (local === text) return;
    const t = window.setTimeout(() => onText(local), DEBOUNCE_MS);
    return () => window.clearTimeout(t);
  }, [local, text, onText]);

  return (
    <div className="searchbar" role="search">
      <label className="search-field">
        <Icon name="search" />
        <span className="sr-only">Search files and folders</span>
        <input
          type="search"
          value={local}
          placeholder="Search files and folders..."
          maxLength={128}
          autoComplete="off"
          onChange={(e) => setLocal(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === 'Escape') {
              setLocal('');
              onText('');
            }
          }}
        />
      </label>
      <div className="segmented" role="group" aria-label="Search scope">
        <Button aria-pressed={scope === 'folder'} onClick={() => onScope('folder')}>
          This folder
        </Button>
        <Button aria-pressed={scope === 'everywhere'} onClick={() => onScope('everywhere')}>
          Everywhere
        </Button>
      </div>
    </div>
  );
}
