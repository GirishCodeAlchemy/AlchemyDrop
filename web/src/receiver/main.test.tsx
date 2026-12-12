import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, vi } from 'vitest';
import { App } from './App';
import { parentPath, shareIdFromPath, tokenFromHash } from './api';

function json(status: number, body: unknown): Response {
  return new Response(body === null ? null : JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  });
}

describe('url helpers', () => {
  it('parses share ids and tokens', () => {
    expect(shareIdFromPath('/s/abc123')).toBe('abc123');
    expect(shareIdFromPath('/s/abc123/browse/x')).toBe('abc123');
    expect(shareIdFromPath('/healthz')).toBeNull();
    expect(tokenFromHash('#k=tok_en-1')).toBe('tok_en-1');
    expect(tokenFromHash('')).toBeNull();
    expect(parentPath('a/b/c')).toBe('a/b');
    expect(parentPath('a')).toBe('');
    expect(parentPath('')).toBe('');
  });
});

describe('receiver app', () => {
  beforeEach(() => {
    window.history.replaceState(null, '', '/s/abc#k=secret');
  });
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('opens a session, strips the fragment and lists entries', async () => {
    const fetchMock = vi.spyOn(globalThis, 'fetch').mockImplementation((input) => {
      const url = String(input);
      if (url.endsWith('/session')) return Promise.resolve(new Response(null, { status: 204 }));
      return Promise.resolve(
        json(200, {
          path: '',
          total: 2,
          entries: [
            { name: 'docs', vpath: 'docs', kind: 'dir' },
            { name: 'a b.txt', vpath: 'a b.txt', kind: 'file', size: 3 },
          ],
        }),
      );
    });
    render(<App />);
    expect(await screen.findByRole('button', { name: /docs/ })).toBeInTheDocument();
    const link = screen.getByRole('link', { name: /a b\.txt/ });
    expect(link.getAttribute('href')).toBe('/api/s/abc/file?path=a+b.txt&dl=1');
    expect(window.location.hash).toBe('');
    expect(fetchMock.mock.calls[0]?.[0]).toBe('/api/s/abc/session');
  });

  it('asks for a password when required', async () => {
    let calls = 0;
    vi.spyOn(globalThis, 'fetch').mockImplementation((input) => {
      const url = String(input);
      if (url.endsWith('/session')) {
        calls += 1;
        return Promise.resolve(
          calls === 1
            ? json(401, { error: { code: 'password_required', message: 'password required' } })
            : new Response(null, { status: 204 }),
        );
      }
      return Promise.resolve(json(200, { path: '', total: 0, entries: [] }));
    });
    render(<App />);
    const input = await screen.findByLabelText('Password');
    fireEvent.change(input, { target: { value: 'pw' } });
    fireEvent.click(screen.getByRole('button', { name: 'Unlock' }));
    await waitFor(() => expect(screen.queryByLabelText('Password')).toBeNull());
    expect(calls).toBe(2);
  });

  it('shows a generic page for unknown shares', async () => {
    vi.spyOn(globalThis, 'fetch').mockResolvedValue(
      json(404, { error: { code: 'not_found', message: 'not found' } }),
    );
    render(<App />);
    expect(await screen.findByText(/Nothing here/)).toBeInTheDocument();
  });
});
