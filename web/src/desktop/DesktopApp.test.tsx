import { act, cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { AdminEvent } from '@shared/api/generated/AdminEvent';
import type { ShareStatus } from '@shared/api/generated/ShareStatus';
import type { ConnectionState } from '@shared/admin/client';
import { toastFor } from './activity';
import { DesktopApp } from './DesktopApp';
import { describeProblem } from './problems';
import type { DesktopClient, DragState, DropReport } from './TauriAdminClient';

function status(over: Partial<ShareStatus> = {}): ShareStatus {
  return {
    summary: {
      id: 'abc',
      roots: [{ alias: 'Project', path: '/Users/me/Project', kind: 'dir' }],
      url: 'http://192.168.1.20:47800/s/abc#k=SECRET',
      created_at: Date.now(),
      password_set: false,
      downloads_completed: 0,
      receivers: 0,
      active_transfers: 0,
      bytes_sent: 0,
    },
    sessions: [],
    transfers: [],
    totals: {
      receivers: 0,
      active_transfers: 0,
      downloads_completed: 0,
      bytes_sent: 0,
      rate_bps: 0,
    },
    qr_svg: '<svg xmlns="http://www.w3.org/2000/svg"></svg>',
    ...over,
  };
}

const SESSION = {
  id: 's1',
  share: 'abc',
  ip: '192.168.1.34',
  user_agent: 'Chrome/macOS',
  connected_at: 0,
  bytes_sent: 0,
  rate_bps: 0,
  active_transfers: 0,
};

interface Fake extends DesktopClient {
  calls: [string, ...unknown[]][];
  current: ShareStatus[];
  picked: string[];
  copyOk: boolean;
  emit: (e: AdminEvent) => void;
  drag: (d: DragState) => void;
  dropped: (r: DropReport) => void;
}

function fakeClient(initial: ShareStatus[] = []): Fake {
  let onEvent: (e: AdminEvent) => void = () => undefined;
  let onState: (s: ConnectionState) => void = () => undefined;
  let onDrag: (d: DragState) => void = () => undefined;
  let onDrop: (r: DropReport) => void = () => undefined;
  const calls: Fake['calls'] = [];
  const fake: Fake = {
    calls,
    current: initial,
    picked: ['/Users/me/Docs'],
    copyOk: true,
    emit: (e) => act(() => onEvent(e)),
    drag: (d) => act(() => onDrag(d)),
    dropped: (r) => act(() => onDrop(r)),
    info: () =>
      Promise.resolve({
        host: 'girish-mbp',
        iface: 'en0',
        ip: '192.168.1.20',
        port: 47800,
        mode: 'http',
        version: '0.1.0',
      }),
    listShares: () => Promise.resolve(fake.current.map((s) => s.summary)),
    status: (id) => Promise.resolve(fake.current.find((s) => s.summary.id === id) as ShareStatus),
    createShare: (req) => {
      calls.push(['create', req]);
      fake.current = [status()];
      return Promise.resolve({ id: 'abc', url: '', qr_svg: '', roots: [] });
    },
    updateShare: (id, patch) => {
      calls.push(['update', id, patch]);
      return Promise.resolve(fake.current[0] as ShareStatus);
    },
    stopShare: (id) => {
      calls.push(['stop', id]);
      return Promise.resolve();
    },
    kick: (sid) => {
      calls.push(['kick', sid]);
      return Promise.resolve();
    },
    accessLog: () => Promise.resolve([]),
    subscribe: (e, s) => {
      onEvent = e;
      onState = s ?? (() => undefined);
      onState('open');
      return () => undefined;
    },
    pickPaths: (kind) => {
      calls.push(['pick', kind]);
      return Promise.resolve(fake.picked);
    },
    copyText: (text) => {
      calls.push(['copy', text]);
      return Promise.resolve(fake.copyOk);
    },
    openReceiverUrl: (id) => {
      calls.push(['open', id]);
      return Promise.resolve();
    },
    onDrag: (h) => {
      onDrag = h;
      return () => undefined;
    },
    onDropResult: (h) => {
      onDrop = h;
      return () => undefined;
    },
  };
  return fake;
}

beforeEach(() => {
  window.localStorage.clear();
});
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe('empty state', () => {
  it('offers a drop zone and the two native pickers, and shows the host in the header', async () => {
    render(<DesktopApp client={fakeClient()} />);
    expect(
      await screen.findByRole('heading', { name: 'Drop files or folders here' }),
    ).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Choose folders…' })).toBeEnabled();
    expect(screen.getByRole('button', { name: 'Choose files…' })).toBeEnabled();
    expect(
      await screen.findByText(/girish-mbp · en0 \(192\.168\.1\.20\) · HTTP/),
    ).toBeInTheDocument();
    await waitFor(() => expect(document.title).toBe('AlchemyDrop — girish-mbp'));
    expect(screen.getByRole('status', { name: 'Total speed' })).toBeInTheDocument();
  });

  it('"Choose folders…" opens the picker and creates a share from the chosen paths', async () => {
    const client = fakeClient();
    client.picked = ['/Users/me/Docs', '/Users/me/Pics'];
    render(<DesktopApp client={client} />);
    await userEvent.click(await screen.findByRole('button', { name: 'Choose folders…' }));
    await waitFor(() => expect(client.calls).toContainEqual(['pick', 'folders']));
    await waitFor(() =>
      expect(client.calls).toContainEqual([
        'create',
        { paths: ['/Users/me/Docs', '/Users/me/Pics'] },
      ]),
    );
    // The new share replaces the empty state.
    expect(await screen.findByRole('region', { name: 'Share Project' })).toBeInTheDocument();
    expect(
      screen.queryByRole('heading', { name: 'Drop files or folders here' }),
    ).not.toBeInTheDocument();
  });

  it('"Choose files…" uses the file picker; cancelling creates nothing', async () => {
    const client = fakeClient();
    client.picked = [];
    render(<DesktopApp client={client} />);
    await userEvent.click(await screen.findByRole('button', { name: 'Choose files…' }));
    await waitFor(() => expect(client.calls).toContainEqual(['pick', 'files']));
    expect(client.calls.some(([name]) => name === 'create')).toBe(false);
  });

  it('shows the reason in a toast when a share cannot be created', async () => {
    const client = fakeClient();
    client.createShare = () => Promise.reject(new Error('cannot share /x/.ssh: hidden'));
    render(<DesktopApp client={client} />);
    await userEvent.click(await screen.findByRole('button', { name: 'Choose folders…' }));
    expect(await screen.findByText(/cannot share \/x\/\.ssh: hidden/)).toBeInTheDocument();
    // The buttons work again afterwards.
    expect(screen.getByRole('button', { name: 'Choose folders…' })).toBeEnabled();
  });
});

describe('drag and drop', () => {
  it('shows "Drop to share" only while files are dragged over the window', async () => {
    const client = fakeClient();
    render(<DesktopApp client={client} />);
    await screen.findByRole('heading', { name: 'Drop files or folders here' });
    expect(screen.queryByText('Drop to share')).not.toBeInTheDocument();
    client.drag({ state: 'enter', count: 2 });
    expect(screen.getByText('Drop to share')).toBeInTheDocument();
    client.drag({ state: 'leave' });
    expect(screen.queryByText('Drop to share')).not.toBeInTheDocument();
  });

  it('turns a drop result into one toast per refused path, and hides the overlay', async () => {
    const client = fakeClient();
    render(<DesktopApp client={client} />);
    await screen.findByRole('heading', { name: 'Drop files or folders here' });
    client.drag({ state: 'enter', count: 2 });
    client.dropped({
      created: null,
      errors: [
        {
          name: '.ssh',
          code: 'hidden_or_symlink_root',
          message: 'cannot share /Users/me/.ssh: hidden',
        },
        { name: 'gone.txt', code: 'invalid_path', message: 'path does not exist' },
      ],
    });
    expect(screen.queryByText('Drop to share')).not.toBeInTheDocument();
    expect(await screen.findByText(/“\.ssh” is hidden or a shortcut/)).toBeInTheDocument();
    expect(screen.getByText(/“gone\.txt” can't be shared/)).toBeInTheDocument();
  });

  it('says sharing started when a drop created a share', async () => {
    const client = fakeClient();
    render(<DesktopApp client={client} />);
    await screen.findByRole('heading', { name: 'Drop files or folders here' });
    client.dropped({ created: 'abc', errors: [] });
    expect(await screen.findByText('Sharing started.')).toBeInTheDocument();
  });

  it('describeProblem words each error code for a person', () => {
    expect(describeProblem({ name: '.ssh', code: 'hidden_or_symlink_root', message: '' })).toMatch(
      /hidden or a shortcut/,
    );
    expect(describeProblem({ name: 'x', code: 'invalid_path', message: '' })).toMatch(/not found/);
    expect(describeProblem({ name: 'x', code: 'bad_request', message: 'too long' })).toMatch(
      /too long/,
    );
    expect(describeProblem({ name: '', code: 'other', message: 'Boom' })).toBe('Boom');
  });
});

describe('share view', () => {
  it('uses the native clipboard and opens the link in the browser', async () => {
    const client = fakeClient([status()]);
    render(<DesktopApp client={client} />);
    const card = await screen.findByRole('region', { name: 'Share Project' });
    expect(within(card).getByAltText('QR code for the share link')).toHaveAttribute('width', '240');

    await userEvent.click(within(card).getByRole('button', { name: 'Copy link' }));
    await waitFor(() =>
      expect(client.calls).toContainEqual(['copy', 'http://192.168.1.20:47800/s/abc#k=SECRET']),
    );
    expect(await screen.findByText('Link copied.')).toBeInTheDocument();

    await userEvent.click(within(card).getByRole('button', { name: 'Open in browser' }));
    expect(client.calls).toContainEqual(['open', 'abc']);
  });

  it('reports a failed copy honestly', async () => {
    const client = fakeClient([status()]);
    client.copyOk = false;
    render(<DesktopApp client={client} />);
    const card = await screen.findByRole('region', { name: 'Share Project' });
    await userEvent.click(within(card).getByRole('button', { name: 'Copy link' }));
    expect(await screen.findByText(/Could not copy the link/)).toBeInTheDocument();
  });

  it('stops immediately when nothing is downloading', async () => {
    const client = fakeClient([status()]);
    render(<DesktopApp client={client} />);
    await userEvent.click(await screen.findByRole('button', { name: 'Stop sharing' }));
    expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument();
    expect(client.calls).toContainEqual(['stop', 'abc']);
  });

  it('asks before stopping while a download is running', async () => {
    const transfer = {
      id: 1,
      session: 's1',
      kind: 'file' as const,
      label: 'a.zip',
      sent: 10,
      total: 100,
      rate_bps: 5,
    };
    const busy = status({
      sessions: [{ ...SESSION, active_transfers: 1 }],
      transfers: [transfer],
    });
    const client = fakeClient([busy]);
    render(<DesktopApp client={client} />);
    await userEvent.click(await screen.findByRole('button', { name: 'Stop sharing' }));
    const confirm = screen.getByRole('alertdialog');
    expect(within(confirm).getByText(/1 download is in progress/)).toBeInTheDocument();
    expect(client.calls.some(([n]) => n === 'stop')).toBe(false);
    await userEvent.click(within(confirm).getByRole('button', { name: 'Keep sharing' }));
    expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument();
    await userEvent.click(screen.getByRole('button', { name: 'Stop sharing' }));
    await userEvent.click(screen.getByRole('button', { name: 'Yes, stop sharing' }));
    expect(client.calls).toContainEqual(['stop', 'abc']);
  });

  it('shows in-window toasts for a receiver, a finished download and an ended share', async () => {
    const client = fakeClient([status()]);
    render(<DesktopApp client={client} />);
    await screen.findByRole('region', { name: 'Share Project' });
    client.emit({ type: 'session_opened', share: 'abc', session: SESSION });
    expect(
      await screen.findByText(/192\.168\.1\.34 connected \(Chrome\/macOS\)/),
    ).toBeInTheDocument();
    client.emit({
      type: 'transfer_started',
      share: 'abc',
      transfer: {
        id: 9,
        session: 's1',
        kind: 'file',
        label: 'report.pdf',
        sent: 0,
        total: 5,
        rate_bps: 0,
      },
    });
    client.emit({
      type: 'transfer_finished',
      share: 'abc',
      session: 's1',
      transfer: 9,
      outcome: 'completed',
      sent: 5,
      duration_ms: 3,
    });
    expect(await screen.findByText('Download completed: report.pdf')).toBeInTheDocument();
    client.emit({ type: 'share_stopped', id: 'abc', reason: 'expired' });
    expect(await screen.findByText('A share expired.')).toBeInTheDocument();
  });
});

describe('toastFor', () => {
  it('only announces completed downloads it saw start, and meaningful stops', () => {
    const labels = new Map<number, string>();
    const finish = (outcome: string, transfer = 1): AdminEvent => ({
      type: 'transfer_finished',
      share: 's',
      session: 'x',
      transfer,
      outcome,
      sent: 1,
      duration_ms: 1,
    });
    expect(toastFor(finish('completed'), labels)).toBeUndefined(); // never started
    toastFor(
      {
        type: 'transfer_started',
        share: 's',
        transfer: { id: 1, session: 'x', kind: 'zip', label: 'All.zip', sent: 0, rate_bps: 0 },
      },
      labels,
    );
    expect(toastFor(finish('client_aborted'), labels)).toBeUndefined();
    expect(labels.size).toBe(0);
    expect(
      toastFor({ type: 'share_stopped', id: 's', reason: 'shutdown' }, labels),
    ).toBeUndefined();
    expect(toastFor({ type: 'share_stopped', id: 's', reason: 'user' }, labels)).toBe(
      'Sharing stopped.',
    );
    expect(
      toastFor({ type: 'share_stopped', id: 's', reason: 'max_downloads_reached' }, labels),
    ).toMatch(/download limit/);
  });
});
