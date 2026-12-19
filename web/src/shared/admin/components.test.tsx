import { act, cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, vi } from 'vitest';
import type { AccessLogEntry } from '../api/generated/AccessLogEntry';
import type { AdminEvent } from '../api/generated/AdminEvent';
import type { ShareStatus } from '../api/generated/ShareStatus';
import { AccessLogTable } from './AccessLogTable';
import { AdminApp } from './AdminApp';
import type { AdminClient, ConnectionState } from './client';
import { buildRequest, CreateShareForm } from './CreateShareForm';
import { formatBytes, formatEta, formatSpan } from './format';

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

interface Fake extends AdminClient {
  emit: (e: AdminEvent) => void;
  state: (s: ConnectionState) => void;
  calls: [string, ...unknown[]][];
  current: ShareStatus[];
}

function fakeClient(initial: ShareStatus[] = []): Fake {
  let onEvent: (e: AdminEvent) => void = () => undefined;
  let onState: (s: ConnectionState) => void = () => undefined;
  const calls: Fake['calls'] = [];
  const fake: Fake = {
    calls,
    current: initial,
    emit: (e) => act(() => onEvent(e)),
    state: (s) => act(() => onState(s)),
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

describe('formatting', () => {
  it('matches the terminal UI', () => {
    expect(formatBytes(680_000_000)).toBe('680 MB');
    expect(formatBytes(1_500)).toBe('1.5 KB');
    expect(formatSpan(125_000)).toBe('2m 05s');
    expect(formatEta(680, 1000, 80)).toBe('ETA 4s');
    expect(formatEta(0, undefined, 80)).toBe('ETA —');
  });
});

describe('create form', () => {
  const base = {
    paths: ['/a'],
    usePassword: false,
    password: '',
    expiry: '',
    customMinutes: '60',
    maxDownloads: '',
  };

  it('validates before anything is sent', () => {
    expect(buildRequest({ ...base, paths: [] })).toMatch(/at least one/);
    expect(buildRequest({ ...base, usePassword: true })).toMatch(/password/);
    expect(buildRequest({ ...base, expiry: 'custom', customMinutes: '0' })).toMatch(/minutes/);
    expect(buildRequest({ ...base, expiry: 'custom', customMinutes: '1.5' })).toMatch(/minutes/);
    expect(buildRequest({ ...base, maxDownloads: '0' })).toMatch(/limit/);
    expect(buildRequest({ ...base, maxDownloads: 'x' })).toMatch(/limit/);
  });

  it('builds the API request', () => {
    expect(
      buildRequest({
        ...base,
        usePassword: true,
        password: 'pw',
        expiry: 'custom',
        customMinutes: '90',
        maxDownloads: '5',
      }),
    ).toEqual({ paths: ['/a'], password: 'pw', expires_in_secs: 5400, max_downloads: 5 });
    expect(buildRequest({ ...base, expiry: '3600' })).toEqual({
      paths: ['/a'],
      expires_in_secs: 3600,
    });
    expect(buildRequest(base)).toEqual({ paths: ['/a'] });
  });

  it('shows validation errors and submits a valid form with suggestions offered', async () => {
    const onCreate = vi.fn().mockResolvedValue(undefined);
    const suggest = vi.fn().mockResolvedValue(['/Users/me/Documents/']);
    render(<CreateShareForm onCreate={onCreate} suggestPaths={suggest} />);
    await userEvent.click(screen.getByRole('button', { name: 'Start sharing' }));
    expect(await screen.findByRole('alert')).toHaveTextContent('Add at least one');
    expect(onCreate).not.toHaveBeenCalled();

    await userEvent.type(screen.getByLabelText('File or folder path'), '~/Doc');
    await waitFor(() => expect(suggest).toHaveBeenCalledWith('~/Doc'));
    await waitFor(() =>
      expect(document.querySelector('datalist option')?.getAttribute('value')).toBe(
        '/Users/me/Documents/',
      ),
    );
    await userEvent.clear(screen.getByLabelText('File or folder path'));
    await userEvent.type(
      screen.getByLabelText('File or folder path'),
      '/Users/me/Documents{Enter}',
    );
    expect(screen.getByRole('list', { name: 'Items to share' })).toHaveTextContent(
      '/Users/me/Documents',
    );
    await userEvent.click(screen.getByLabelText('Require a password'));
    await userEvent.type(screen.getByLabelText('Password'), 'hunter2');
    await userEvent.selectOptions(screen.getByLabelText('Stop sharing after'), '2 hours');
    await userEvent.type(screen.getByLabelText('Download limit (optional)'), '3');
    await userEvent.click(screen.getByRole('button', { name: 'Start sharing' }));
    await waitFor(() =>
      expect(onCreate).toHaveBeenCalledWith({
        paths: ['/Users/me/Documents'],
        password: 'hunter2',
        expires_in_secs: 7200,
        max_downloads: 3,
      }),
    );
  });

  it('shows the sender-side error when the share cannot be created', async () => {
    const onCreate = vi.fn().mockRejectedValue(new Error('that path is hidden'));
    render(<CreateShareForm onCreate={onCreate} />);
    await userEvent.type(screen.getByLabelText('File or folder path'), '/x/.secret');
    await userEvent.click(screen.getByRole('button', { name: 'Start sharing' }));
    expect(await screen.findByRole('alert')).toHaveTextContent('that path is hidden');
  });
});

describe('access log', () => {
  it('filters by action', async () => {
    const entries: AccessLogEntry[] = [
      {
        ts: 1,
        ip: '10.0.0.1',
        user_agent: 'Chrome',
        action: 'download',
        vpath: 'a.txt',
        bytes: 10,
        outcome: 'completed',
      },
      { ts: 2, ip: '10.0.0.2', user_agent: 'Safari', action: 'list', vpath: '', outcome: 'ok' },
      { ts: 3, ip: '10.0.0.3', user_agent: 'Firefox', action: 'kicked', outcome: 'ok' },
    ];
    render(<AccessLogTable entries={entries} />);
    expect(screen.getAllByRole('row')).toHaveLength(4); // header + 3
    await userEvent.selectOptions(screen.getByLabelText('Show'), 'Downloads');
    expect(screen.getAllByRole('row')).toHaveLength(2);
    expect(screen.getByText('a.txt')).toBeInTheDocument();
    expect(screen.queryByText('10.0.0.2')).not.toBeInTheDocument();
  });
});

describe('dashboard', () => {
  it('shows a share live: receiver, progress, speed, then kick and stop with confirmation', async () => {
    const client = fakeClient([status()]);
    render(<AdminApp client={client} />);
    const card = await screen.findByRole('region', { name: 'Share Project' });
    expect(within(card).getByLabelText('Share link')).toHaveValue(
      'http://192.168.1.20:47800/s/abc#k=SECRET',
    );
    expect(within(card).getByAltText('QR code for the share link')).toBeInTheDocument();
    expect(await screen.findByText(/girish-mbp/)).toBeInTheDocument();

    client.state('open');
    expect(await screen.findByText('Connected')).toBeInTheDocument();
    client.emit({ type: 'session_opened', share: 'abc', session: SESSION });
    expect(await within(card).findByText('192.168.1.34')).toBeInTheDocument();
    client.emit({
      type: 'transfer_started',
      share: 'abc',
      transfer: {
        id: 1,
        session: 's1',
        kind: 'zip',
        label: 'Project.zip',
        sent: 0,
        total: 1000,
        rate_bps: 0,
      },
    });
    client.emit({
      type: 'transfer_progress',
      share: 'abc',
      session: 's1',
      transfer: 1,
      sent: 400,
      total: 1000,
      rate_bps: 200,
    });
    client.emit({ type: 'aggregate_rate', bps: 85_000_000 });
    expect(within(card).getByRole('progressbar', { name: /Progress of Project.zip/ })).toHaveValue(
      400,
    );
    expect(within(card).getByText(/40% · 400 B of 1.0 KB/)).toBeInTheDocument();
    expect(screen.getByLabelText('Total speed')).toHaveTextContent('85 MB/s');

    await userEvent.click(within(card).getByRole('button', { name: 'Kick 192.168.1.34' }));
    expect(client.calls).toContainEqual(['kick', 's1']);

    await userEvent.click(within(card).getByRole('button', { name: 'Stop sharing' }));
    const confirm = within(card).getByRole('alertdialog');
    expect(confirm).toHaveTextContent('1 download is in progress and will be cut');
    expect(client.calls.some((c) => c[0] === 'stop')).toBe(false);
    await userEvent.click(within(confirm).getByRole('button', { name: 'Keep sharing' }));
    expect(within(card).queryByRole('alertdialog')).not.toBeInTheDocument();
    await userEvent.click(within(card).getByRole('button', { name: 'Stop sharing' }));
    await userEvent.click(screen.getByRole('button', { name: 'Yes, stop sharing' }));
    expect(client.calls).toContainEqual(['stop', 'abc']);

    client.emit({ type: 'share_stopped', id: 'abc', reason: 'user' });
    expect(await within(card).findByText('This share was stopped.')).toBeInTheDocument();
    expect(within(card).queryByLabelText('Share link')).not.toBeInTheDocument();
    await userEvent.click(within(card).getByRole('button', { name: 'Dismiss' }));
    expect(await screen.findByText('Nothing is being shared')).toBeInTheDocument();
  });

  it('stops at once when nothing is downloading', async () => {
    const client = fakeClient([status()]);
    render(<AdminApp client={client} />);
    await userEvent.click(await screen.findByRole('button', { name: 'Stop sharing' }));
    expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument();
    expect(client.calls).toContainEqual(['stop', 'abc']);
  });

  it('changes password (with sign-out), expiry and limit through the API', async () => {
    const client = fakeClient([status({ sessions: [SESSION] })]);
    render(<AdminApp client={client} />);
    await userEvent.click(await screen.findByRole('button', { name: 'Set password' }));
    await userEvent.type(screen.getByLabelText('New password'), 'new-pw');
    await userEvent.click(screen.getByLabelText('Also sign out current receivers'));
    await userEvent.click(screen.getByRole('button', { name: 'Apply' }));
    await waitFor(() =>
      expect(client.calls).toContainEqual([
        'update',
        'abc',
        { password: 'new-pw', sign_out_receivers: true },
      ]),
    );

    await userEvent.selectOptions(screen.getByLabelText('Change expiry'), '2 hours');
    await userEvent.click(screen.getByRole('button', { name: 'Set expiry' }));
    await waitFor(() =>
      expect(client.calls).toContainEqual(['update', 'abc', { expires_in_secs: 7200 }]),
    );

    await userEvent.type(screen.getByLabelText('Download limit'), '4');
    await userEvent.click(screen.getByRole('button', { name: 'Set limit' }));
    await waitFor(() =>
      expect(client.calls).toContainEqual(['update', 'abc', { max_downloads: 4 }]),
    );
  });

  it('rejects a bad download limit locally', async () => {
    const client = fakeClient([status()]);
    render(<AdminApp client={client} />);
    await userEvent.type(await screen.findByLabelText('Download limit'), '0');
    await userEvent.click(screen.getByRole('button', { name: 'Set limit' }));
    expect(await screen.findByText(/whole number, at least 1/)).toBeInTheDocument();
    expect(client.calls).toEqual([]);
  });

  it('shows a connection pill that follows the event stream', async () => {
    const client = fakeClient();
    render(<AdminApp client={client} />);
    await screen.findByText('Nothing is being shared');
    expect(screen.getByText('Reconnecting…')).toBeInTheDocument();
    client.state('open');
    expect(await screen.findByText('Connected')).toBeInTheDocument();
    client.state('closed');
    expect(await screen.findByText('Disconnected')).toBeInTheDocument();
  });

  it('a share created elsewhere (terminal) appears after share_created', async () => {
    const client = fakeClient();
    render(<AdminApp client={client} />);
    await screen.findByText('Nothing is being shared');
    const created = status();
    client.current = [created];
    client.emit({ type: 'share_created', share: created.summary });
    expect(await screen.findByRole('region', { name: 'Share Project' })).toBeInTheDocument();
  });

  it('shows the certificate fingerprint and how receivers verify it on an HTTPS sender', async () => {
    const client = fakeClient();
    client.info = () =>
      Promise.resolve({
        host: 'girish-mbp',
        iface: 'en0',
        ip: '192.168.1.20',
        port: 47800,
        mode: 'https',
        tls_fingerprint: 'AB12-CD34-EF56-7890',
        version: '0.1.0',
      });
    render(<AdminApp client={client} />);
    expect(await screen.findByText('AB12-CD34-EF56-7890')).toBeInTheDocument();
    expect(screen.getByText(/alchemydrop get/)).toBeInTheDocument();
  });

  it('shows no fingerprint help on a plain HTTP sender', async () => {
    render(<AdminApp client={fakeClient()} />);
    await screen.findByText(/unencrypted on your network/);
    expect(screen.queryByText(/fingerprint/)).toBeNull();
  });
});
