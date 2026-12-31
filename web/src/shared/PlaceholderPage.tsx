import { useEffect, useState } from 'react';

export interface PlaceholderPageProps {
  /** Which bundle this is: receiver, admin or desktop. */
  title: 'receiver' | 'admin' | 'desktop';
  /** When set, the page fetches this URL and shows the server version. */
  healthUrl?: string;
}

/** Minimal M0 page proving the bundle is built, embedded and served. */
export function PlaceholderPage({ title, healthUrl }: PlaceholderPageProps) {
  const [version, setVersion] = useState<string | null>(null);

  useEffect(() => {
    if (!healthUrl) return;
    let cancelled = false;
    fetch(healthUrl)
      .then((r) => r.json())
      .then((j: { version?: string }) => {
        if (!cancelled) setVersion(j.version ?? null);
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, [healthUrl]);

  return (
    <main style={{ fontFamily: 'system-ui, sans-serif', padding: '2rem' }}>
      <h1>AlchemyDrop · {title}</h1>
      {healthUrl && <p data-testid="version">{version ? `Server v${version}` : 'Connecting…'}</p>}
    </main>
  );
}
