import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, vi } from 'vitest';
import { AdminApiError } from '@shared/admin/client';
import { Gate, readAdminToken } from './Gate';
import { HttpAdminClient } from './HttpAdminClient';

beforeEach(() => {
  window.history.replaceState(null, '', '/admin/');
});
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe('admin token in the address', () => {
  it('reads #t= and nothing else', () => {
    expect(readAdminToken('#t=abc_DEF-123')).toBe('abc_DEF-123');
    expect(readAdminToken('')).toBeNull();
    expect(readAdminToken('#k=abc')).toBeNull();
    expect(readAdminToken('#t=%E0%A4%A')).toBeNull();
  });
});

describe('dashboard gate', () => {
  it('signs in with the token, removes it from the address bar and opens the dashboard', async () => {
    window.history.replaceState(null, '', '/admin/#t=secret-admin-token');
    const client = new HttpAdminClient();
    const signIn = vi.spyOn(client, 'signIn').mockResolvedValue();
    vi.spyOn(client, 'info').mockResolvedValue({
      host: 'h',
      iface: 'en0',
      ip: '10.0.0.2',
      port: 1,
      mode: 'http',
      version: '1',
    });
    vi.spyOn(client, 'listShares').mockResolvedValue([]);
    vi.spyOn(client, 'subscribe').mockReturnValue(() => undefined);
    render(<Gate client={client} />);
    expect(await screen.findByRole('heading', { name: 'Share files' })).toBeInTheDocument();
    expect(signIn).toHaveBeenCalledWith('secret-admin-token');
    expect(window.location.hash).toBe('');
  });

  it('without a valid session it asks to open the dashboard from AlchemyDrop', async () => {
    const client = new HttpAdminClient();
    vi.spyOn(client, 'info').mockRejectedValue(new AdminApiError(401, 'unauthorized', 'no'));
    render(<Gate client={client} />);
    expect(await screen.findByText('Open the dashboard from AlchemyDrop')).toBeInTheDocument();
  });

  it('a rejected token is the same message and the token stays out of the page', async () => {
    window.history.replaceState(null, '', '/admin/#t=wrong');
    const client = new HttpAdminClient();
    vi.spyOn(client, 'signIn').mockRejectedValue(new AdminApiError(401, 'unauthorized', 'no'));
    render(<Gate client={client} />);
    expect(await screen.findByText('Open the dashboard from AlchemyDrop')).toBeInTheDocument();
    expect(document.body.textContent).not.toContain('wrong');
  });

  it('shows a different message when AlchemyDrop cannot be reached', async () => {
    const client = new HttpAdminClient();
    vi.spyOn(client, 'info').mockRejectedValue(new AdminApiError(0, 'network', 'Cannot reach it.'));
    render(<Gate client={client} />);
    expect(await screen.findByText('Cannot reach AlchemyDrop')).toBeInTheDocument();
    expect(screen.getByText('Cannot reach it.')).toBeInTheDocument();
  });
});
