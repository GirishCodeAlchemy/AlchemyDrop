import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, vi } from 'vitest';
import { App } from './App';
import { useDownloads, useSelection, useUi } from './stores';
import { clear } from '../features/selection/model';

type Entry = Record<string, unknown>;

const ENTRIES: Entry[] = [
  { name: 'docs', vpath: 'docs', kind: 'dir', size: 300, child_count: 3 },
  { name: 'a.txt', vpath: 'a.txt', kind: 'file', size: 10, mime: 'text/plain' },
  { name: 'b.png', vpath: 'b.png', kind: 'file', size: 20, mime: 'image/png' },
  { name: 'c.pdf', vpath: 'c.pdf', kind: 'file', size: 30, mime: 'application/pdf' },
  { name: 'd.bin', vpath: 'd.bin', kind: 'file', size: 40 },
  { name: 'e.bin', vpath: 'e.bin', kind: 'file', size: 50 },
];

const FULL_INFO = {
  host_name: 'Office-Laptop-01',
  version: '0.1.0',
  password_required: false,
  share_id: 'abc',
  roots: [],
  features: { zip: false, progress: false, search: true, preview: true },
};

function json(status: number, body: unknown, headers: Record<string, string> = {}): Response {
  return new Response(body === null ? null : JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json', ...headers },
  });
}

interface Server {
  calls: string[];
  fetch: ReturnType<typeof vi.spyOn>;
}

function fakeServer(
  over: (url: URL, init?: RequestInit) => Response | undefined = () => undefined,
): Server {
  const calls: string[] = [];
  const spy = vi.spyOn(globalThis, 'fetch').mockImplementation((input, init) => {
    const url = new URL(String(input), 'http://localhost');
    calls.push(url.pathname + url.search);
    const custom = over(url, init);
    if (custom) return Promise.resolve(custom);
    if (url.pathname.endsWith('/session'))
      return Promise.resolve(new Response(null, { status: 204 }));
    if (url.pathname.endsWith('/info')) return Promise.resolve(json(200, FULL_INFO));
    if (url.pathname.endsWith('/list')) {
      const path = url.searchParams.get('path') ?? '';
      const entries =
        path === ''
          ? ENTRIES
          : [{ name: 'inner.txt', vpath: `${path}/inner.txt`, kind: 'file', size: 5 }];
      return Promise.resolve(json(200, { path, entries, total: entries.length }));
    }
    if (url.pathname.endsWith('/search')) {
      const q = url.searchParams.get('q') ?? '';
      const hit = { name: 'inner.txt', vpath: 'docs/inner.txt', kind: 'file', size: 5 };
      return Promise.resolve(
        json(200, {
          query: q,
          results: q === 'inner' ? [hit] : [],
          truncated: false,
          index_state: 'ready',
        }),
      );
    }
    if (url.pathname.endsWith('/preview')) {
      return Promise.resolve(
        new Response('hello preview', { status: 200, headers: { 'Content-Type': 'text/plain' } }),
      );
    }
    return Promise.resolve(json(404, { error: { code: 'not_found', message: 'not found' } }));
  });
  return { calls, fetch: spy };
}

function visit(url: string) {
  window.history.replaceState(null, '', url);
}

beforeEach(() => {
  window.localStorage.clear();
  useSelection.setState({ state: clear() });
  useDownloads.setState({ items: [], nextId: 1 });
  useUi.setState({
    shareId: null,
    view: 'list',
    searchText: '',
    searchScope: 'folder',
    highlight: null,
    previewing: null,
    downloadsOpen: false,
  });
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe('unlock flow', () => {
  it('opens a session with the fragment token, strips it and shows the folder', async () => {
    const server = fakeServer();
    visit('/s/abc#k=secret-token');
    render(<App />);
    expect(await screen.findByRole('row', { name: /docs/ })).toBeInTheDocument();
    expect(screen.getByText('Office-Laptop-01')).toBeInTheDocument();
    expect(window.location.hash).toBe('');
    expect(server.calls[0]).toBe('/api/s/abc/session');
    expect(screen.getByText('Connected')).toBeInTheDocument();
  });

  it('asks for the password when required and retries with it', async () => {
    let attempts = 0;
    fakeServer((url, init) => {
      if (!url.pathname.endsWith('/session')) return undefined;
      attempts += 1;
      const body = JSON.parse(String(init?.body)) as { password?: string };
      if (!body.password) return json(401, { error: { code: 'password_required', message: 'x' } });
      if (body.password !== 'right')
        return json(401, { error: { code: 'invalid_password', message: 'x' } });
      return new Response(null, { status: 204 });
    });
    visit('/s/abc#k=tok');
    render(<App />);
    const input = await screen.findByLabelText('Password');
    await userEvent.type(input, 'wrong');
    await userEvent.click(screen.getByRole('button', { name: 'Unlock' }));
    expect(await screen.findByRole('alert')).toHaveTextContent('Wrong password');
    await userEvent.clear(screen.getByLabelText('Password'));
    await userEvent.type(screen.getByLabelText('Password'), 'right');
    await userEvent.click(screen.getByRole('button', { name: 'Unlock' }));
    expect(await screen.findByRole('row', { name: /docs/ })).toBeInTheDocument();
    expect(attempts).toBe(3);
  });

  it('shows a generic page for unknown shares', async () => {
    fakeServer((url) =>
      url.pathname.endsWith('/session')
        ? json(404, { error: { code: 'not_found', message: 'x' } })
        : undefined,
    );
    visit('/s/nope#k=tok');
    render(<App />);
    expect(await screen.findByText('Nothing here')).toBeInTheDocument();
  });

  it('tells the user when the session is gone and there is no token', async () => {
    fakeServer((url) =>
      url.pathname.endsWith('/info')
        ? json(200, { host_name: 'h', version: '1', password_required: false })
        : undefined,
    );
    visit('/s/abc');
    render(<App />);
    expect(await screen.findByText('Your session ended')).toBeInTheDocument();
  });

  it('shows an error with a retry button when the sender is unreachable', async () => {
    vi.spyOn(globalThis, 'fetch').mockRejectedValue(new TypeError('network'));
    visit('/s/abc');
    render(<App />);
    expect(await screen.findByText('Cannot reach the sender')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Try again' })).toBeInTheDocument();
  });
});

async function openExplorer() {
  fakeServer();
  visit('/s/abc/browse');
  render(<App />);
  await screen.findByRole('row', { name: /docs/ });
}

describe('explorer', () => {
  const row = (n: RegExp) => screen.getByRole('row', { name: n });

  it('renders the summary, ARIA grid and type labels', async () => {
    await openExplorer();
    expect(screen.getByRole('grid', { name: 'Shared files' })).toBeInTheDocument();
    expect(screen.getByText(/6 items · 1 folder/)).toBeInTheDocument();
    expect(within(row(/c\.pdf/)).getByText('PDF')).toBeInTheDocument();
    expect(
      within(row(/docs/)).getByText('3 files · 300 B', { selector: '.cell-size' }),
    ).toBeInTheDocument();
  });

  it('click selects, shift-click selects a range, ctrl-click toggles, Clear empties', async () => {
    await openExplorer();
    fireEvent.click(row(/a\.txt/));
    fireEvent.click(row(/d\.bin/), { shiftKey: true });
    const bar = screen.getByRole('region', { name: 'Selection' });
    expect(bar).toHaveTextContent('4 files · 100 B'); // a, b, c, d = 10+20+30+40
    fireEvent.click(row(/b\.png/), { ctrlKey: true });
    expect(bar).toHaveTextContent('3 files · 80 B');
    fireEvent.click(screen.getByRole('button', { name: 'Clear' }));
    expect(screen.queryByRole('region', { name: 'Selection' })).toBeNull();
  });

  it('selecting a folder shows folders and its size; ZIP is disabled without the feature', async () => {
    await openExplorer();
    await userEvent.click(within(row(/docs/)).getByRole('checkbox', { name: 'Select docs' }));
    fireEvent.click(row(/e\.bin/), { ctrlKey: true });
    const bar = screen.getByRole('region', { name: 'Selection' });
    expect(bar).toHaveTextContent('1 file · 1 folder · 350 B');
    expect(within(bar).getByRole('button', { name: 'Download' })).toBeDisabled();
    expect(within(bar).queryByRole('button', { name: 'Download separately' })).toBeNull();
  });

  it('a single selected file downloads directly', async () => {
    await openExplorer();
    const click = vi
      .spyOn(HTMLAnchorElement.prototype, 'click')
      .mockImplementation(() => undefined);
    fireEvent.click(row(/a\.txt/));
    await userEvent.click(screen.getByRole('button', { name: 'Download' }));
    expect(click).toHaveBeenCalledTimes(1);
    expect(useDownloads.getState().items[0]).toMatchObject({ name: 'a.txt', state: 'started' });
    // the downloads panel lists it
    await userEvent.click(screen.getByRole('button', { name: /Downloads \(1\)/ }));
    expect(screen.getByText(/Started in browser/)).toBeInTheDocument();
  });

  it('"Download separately" starts one download per file, 300 ms apart', async () => {
    await openExplorer();
    const times: number[] = [];
    vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => {
      times.push(Date.now());
    });
    fireEvent.click(row(/a\.txt/));
    fireEvent.click(row(/e\.bin/), { shiftKey: true });
    await userEvent.click(screen.getByRole('button', { name: 'Download separately' }));
    await waitFor(() => expect(times).toHaveLength(5), { timeout: 4000 });
    for (let i = 1; i < times.length; i += 1) {
      expect((times[i] as number) - (times[i - 1] as number)).toBeGreaterThanOrEqual(250);
    }
  });

  it('keyboard: arrows move, space selects, enter opens a folder, Esc clears', async () => {
    await openExplorer();
    const grid = screen.getByRole('grid', { name: 'Shared files' });
    row(/docs/).focus();
    fireEvent.keyDown(grid, { key: 'ArrowDown' });
    await waitFor(() => expect(row(/a\.txt/)).toHaveFocus());
    fireEvent.keyDown(grid, { key: ' ' });
    expect(screen.getByRole('region', { name: 'Selection' })).toHaveTextContent('1 file');
    fireEvent.keyDown(grid, { key: 'a', ctrlKey: true });
    expect(screen.getByRole('region', { name: 'Selection' })).toHaveTextContent(
      '5 files · 1 folder',
    );
    fireEvent.keyDown(grid, { key: 'Escape' });
    expect(screen.queryByRole('region', { name: 'Selection' })).toBeNull();
    fireEvent.keyDown(grid, { key: 'Home' });
    await waitFor(() => expect(row(/docs/)).toHaveFocus());
    fireEvent.keyDown(grid, { key: 'Enter' });
    await waitFor(() => expect(window.location.pathname).toBe('/s/abc/browse/docs'));
    expect(await screen.findByRole('row', { name: /inner\.txt/ })).toBeInTheDocument();
  });

  it('sorting persists per share and is sent to the server', async () => {
    const server = fakeServer();
    visit('/s/abc/browse');
    render(<App />);
    await screen.findByRole('row', { name: /docs/ });
    await userEvent.click(screen.getByRole('button', { name: 'Sort' }));
    await userEvent.click(screen.getByRole('menuitemradio', { name: 'Size (largest first)' }));
    await waitFor(() =>
      expect(server.calls.some((c) => c.includes('sort=size&order=desc'))).toBe(true),
    );
    expect(JSON.parse(window.localStorage.getItem('ad.sort.abc') ?? '{}')).toEqual({
      key: 'size',
      order: 'desc',
    });
  });

  it('search: debounced, shows hits with their folder, opening one navigates and highlights', async () => {
    const server = fakeServer();
    visit('/s/abc/browse');
    render(<App />);
    await screen.findByRole('row', { name: /docs/ });
    await userEvent.type(screen.getByRole('searchbox'), 'inner');
    const hit = await screen.findByRole('row', { name: /inner\.txt/ });
    expect(hit).toHaveTextContent('in docs');
    expect(server.calls.filter((c) => c.includes('/search')).length).toBe(1); // debounced to one request
    fireEvent.doubleClick(hit);
    await waitFor(() => expect(window.location.pathname).toBe('/s/abc/browse/docs'));
    expect(useUi.getState().highlight).toBe('docs/inner.txt');
    expect(screen.getByRole('searchbox')).toHaveValue('');
  });

  it('search with no matches says so', async () => {
    await openExplorer();
    await userEvent.type(screen.getByRole('searchbox'), 'zzz');
    expect(await screen.findByText('No matches')).toBeInTheDocument();
  });

  it('preview drawer opens from the eye button, shows text and closes with Escape', async () => {
    await openExplorer();
    await userEvent.click(within(row(/a\.txt/)).getByRole('button', { name: 'Preview a.txt' }));
    const dialog = await screen.findByRole('dialog', { name: 'a.txt' });
    expect(await within(dialog).findByText('hello preview')).toBeInTheDocument();
    expect(within(dialog).getByText('Path')).toBeInTheDocument();
    expect(within(dialog).queryByText(/SHA-256/)).toBeNull();
    fireEvent.keyDown(dialog, { key: 'Escape' });
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  });

  it('files without a previewer have no eye button', async () => {
    await openExplorer();
    expect(within(row(/d\.bin/)).queryByRole('button', { name: /Preview/ })).toBeNull();
  });

  it('shows an error state with retry when a folder cannot be loaded', async () => {
    fakeServer((url) =>
      url.pathname.endsWith('/list')
        ? json(500, { error: { code: 'internal', message: 'boom' } })
        : undefined,
    );
    visit('/s/abc/browse');
    render(<App />);
    expect(await screen.findByText('Could not load this folder')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Try again' })).toBeInTheDocument();
  });

  it('shows the empty state', async () => {
    fakeServer((url) =>
      url.pathname.endsWith('/list') ? json(200, { path: '', entries: [], total: 0 }) : undefined,
    );
    visit('/s/abc/browse');
    render(<App />);
    expect(await screen.findByText('This folder is empty')).toBeInTheDocument();
  });

  it('grid view renders tiles and lazy image thumbnails from /preview', async () => {
    await openExplorer();
    await userEvent.click(screen.getByRole('button', { name: 'Grid view' }));
    const tiles = await screen.findAllByRole('gridcell');
    expect(tiles.length).toBeGreaterThanOrEqual(6);
    const img = document.querySelector('.tile img');
    expect(img).toHaveAttribute('loading', 'lazy');
    expect(img?.getAttribute('src')).toBe('/api/s/abc/preview?path=b.png');
  });
});
