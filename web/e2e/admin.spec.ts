import AxeBuilder from '@axe-core/playwright';
import { expect, test, type BrowserContext, type Page } from '@playwright/test';
import { spawn, type ChildProcess } from 'node:child_process';
import {
  closeSync,
  mkdirSync,
  mkdtempSync,
  openSync,
  ftruncateSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import http from 'node:http';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

// The sender dashboard end to end: `alchemydrop share --browser`, a second browser
// context as the receiver, a real in-flight download, kick, password change and stop.
// Needs `npm run build` and a debug `alchemydrop` binary (global setup builds the binary).
test.skip(
  ({ browserName }) => browserName !== 'chromium',
  'one browser is enough for the dashboard',
);
test.use({ storageState: { cookies: [], origins: [] } });

const REPO = resolve(import.meta.dirname, '..', '..');
const BIN = join(
  REPO,
  'target',
  'debug',
  process.platform === 'win32' ? 'alchemydrop.exe' : 'alchemydrop',
);
const BIG = 256 * 1024 * 1024;

interface Sender {
  child: ChildProcess;
  adminUrl: string;
  dir: string;
  shared: string;
}

let sender: Sender;

function startSender(): Promise<Sender> {
  const dir = mkdtempSync(join(tmpdir(), 'ad-admin-e2e-'));
  const starter = join(dir, 'starter');
  const shared = join(dir, 'Shared Files');
  mkdirSync(starter);
  writeFileSync(join(starter, 'hello.txt'), 'hello\n');
  mkdirSync(shared);
  writeFileSync(join(shared, 'small.txt'), 'small\n');
  const fd = openSync(join(shared, 'big.bin'), 'w');
  ftruncateSync(fd, BIG); // sparse: no disk used, still a 256 MB download
  closeSync(fd);

  return new Promise((resolveStart, reject) => {
    const child = spawn(
      BIN,
      [
        'share',
        starter,
        '--browser',
        '--no-tui',
        '--bind',
        '127.0.0.1',
        '--port',
        '0',
        '--admin-port',
        '0',
      ],
      {
        env: { ...process.env, ALCHEMYDROP_NO_BROWSER: '1', ALCHEMYDROP_LOGIN_RATE: '10000' },
        stdio: ['ignore', 'pipe', 'inherit'],
      },
    );
    let buf = '';
    const timer = setTimeout(() => reject(new Error(`sender did not start: ${buf}`)), 30_000);
    child.stdout.on('data', (chunk: Buffer) => {
      buf += chunk.toString();
      const m = /(http:\/\/127\.0\.0\.1:\d+\/admin#t=\S+)/.exec(buf);
      if (m?.[1]) {
        clearTimeout(timer);
        resolveStart({ child, adminUrl: m[1], dir, shared });
      }
    });
    child.on('exit', (code) => reject(new Error(`sender exited early (${String(code)}): ${buf}`)));
  });
}

test.beforeAll(async () => {
  sender = await startSender();
});

test.afterAll(() => {
  sender.child.kill();
  rmSync(sender.dir, { recursive: true, force: true });
});

/** A download that the receiver reads slowly, so it stays in flight. */
interface Slow {
  statusCode: Promise<number>;
  /** Resolves with the byte count once the connection ends. */
  finished: Promise<number>;
  resume: () => void;
}

function slowDownload(link: string, cookie: string): Slow {
  const u = new URL(link);
  const id = u.pathname.split('/')[2] as string;
  let resume = () => undefined as void;
  let received = 0;
  let resolveStatus: (n: number) => void = () => undefined;
  const statusCode = new Promise<number>((r) => (resolveStatus = r));
  const finished = new Promise<number>((resolveDone) => {
    const req = http.get(
      {
        host: u.hostname,
        port: u.port,
        path: `/api/s/${id}/file?${new URLSearchParams({ path: 'Shared Files/big.bin', dl: '1' }).toString()}`,
        headers: { Cookie: cookie },
      },
      (res) => {
        resolveStatus(res.statusCode ?? 0);
        res.on('data', (c: Buffer) => (received += c.length));
        res.on('close', () => resolveDone(received));
        res.on('error', () => resolveDone(received));
        res.pause(); // the sender's socket buffer fills and the transfer stays in flight
        resume = () => res.resume();
      },
    );
    req.on('error', () => resolveDone(received));
  });
  return { statusCode, finished, resume: () => resume() };
}

async function sessionCookie(context: BrowserContext): Promise<string> {
  const cookies = await context.cookies();
  const c = cookies.find((x) => x.name.startsWith('ad_sid_'));
  if (!c) throw new Error('the receiver has no session cookie');
  return `${c.name}=${c.value}`;
}

async function serious(page: Page) {
  const results = await new AxeBuilder({ page }).analyze();
  return results.violations
    .filter((v) => v.impact === 'serious' || v.impact === 'critical')
    .map((v) => ({ id: v.id, nodes: v.nodes.map((n) => n.target.join(' ')).slice(0, 3) }));
}

test('create, watch live, kick, change the password, and stop', async ({ page, browser }) => {
  test.setTimeout(120_000);

  // -- open the dashboard with the link from the sender; the key leaves the address bar
  await page.goto(sender.adminUrl);
  await expect(page.getByRole('heading', { name: 'Share files' })).toBeVisible();
  expect(new URL(page.url()).hash).toBe('');
  await expect(page.getByRole('region', { name: 'Share starter' })).toBeVisible(); // the share from the command line

  // -- create a share from the dashboard
  await page.getByLabel('File or folder path').fill(sender.shared);
  await page.getByRole('button', { name: 'Add' }).click();
  await page.getByLabel('Stop sharing after').selectOption({ label: '8 hours' });
  await page.getByLabel('Download limit (optional)').fill('10');
  await page.getByRole('button', { name: 'Start sharing' }).click();
  const card = page.getByRole('region', { name: 'Share Shared Files' });
  await expect(card).toBeVisible();
  await expect(card.getByText(/Expires in 7h/)).toBeVisible();
  await expect(card.getByText('0 of 10 completed')).toBeVisible();
  await expect(card.getByAltText('QR code for the share link')).toBeVisible();
  const link = await card.getByLabel('Share link').inputValue();
  expect(link).toMatch(/^http:\/\/127\.0\.0\.1:\d+\/s\/[^#]+#k=.+/);
  await expect(page.getByText('Connected', { exact: true })).toBeVisible();

  // -- a receiver in a second browser context
  const receiverContext = await browser.newContext();
  const receiver = await receiverContext.newPage();
  await receiver.goto(link);
  await expect(receiver.getByRole('grid', { name: 'Shared files' })).toBeVisible();
  await expect(receiver.getByText('Connected', { exact: true })).toBeVisible();
  await expect(card.getByRole('table', { name: 'Connected receivers' })).toContainText('127.0.0.1');

  // -- an in-flight download shows up live
  const slow = slowDownload(link, await sessionCookie(receiverContext));
  expect(await slow.statusCode).toBe(200);
  const transfer = card.getByRole('progressbar', { name: /Progress of big\.bin/ });
  await expect(transfer).toBeVisible();
  await expect(card.getByLabel('Downloads in progress')).toContainText('big.bin');
  await expect(page.getByLabel('Total speed')).toBeVisible();
  expect(await serious(page)).toEqual([]);
  if (process.env.AD_E2E_SCREENSHOTS) {
    await page.setViewportSize({ width: 1280, height: 1000 });
    await card.getByText('Access log').click();
    await page.screenshot({ path: '../docs/screenshots/m4-dashboard.png', fullPage: true });
    await card.getByText('Access log').click(); // close it again for the steps below
  }

  // -- kick: the receiver is told, and the download is cut
  await card.getByRole('button', { name: 'Kick 127.0.0.1' }).click();
  await expect(receiver.getByText('You were disconnected by the sender.')).toBeVisible();
  await expect(card.getByText(/Waiting for receivers/)).toBeVisible();
  await expect(card.getByText('No downloads in progress.')).toBeVisible();
  slow.resume();
  expect(await slow.finished).toBeLessThan(BIG);
  await card.getByText('Access log').click();
  await card.getByLabel('Show').selectOption({ label: 'Kicks' });
  await expect(card.getByRole('table', { name: 'Access log' })).toContainText('Kicks');

  // -- a fresh receiver, then a password change that signs it out
  await receiverContext.close();
  const second = await browser.newContext();
  const page2 = await second.newPage();
  await page2.goto(link);
  await expect(page2.getByRole('grid', { name: 'Shared files' })).toBeVisible();
  await card.getByRole('button', { name: 'Set password' }).click();
  await card.getByLabel('New password').fill('new-pass-1');
  await card.getByLabel('Also sign out current receivers').check();
  await card.getByRole('button', { name: 'Apply' }).click();
  await expect(card.getByRole('button', { name: 'Change password' })).toBeVisible();
  await expect(page2.getByText(/The sender changed the password/)).toBeVisible();
  await page2.getByLabel('Password').fill('new-pass-1');
  await page2.getByRole('button', { name: 'Unlock' }).click();
  await expect(page2.getByRole('grid', { name: 'Shared files' })).toBeVisible();

  // -- stop with a download in flight: confirmation, then everything ends quickly
  const slow2 = slowDownload(link, await sessionCookie(second));
  expect(await slow2.statusCode).toBe(200);
  await expect(card.getByRole('progressbar', { name: /Progress of big\.bin/ })).toBeVisible();
  await card.getByRole('button', { name: 'Stop sharing' }).click();
  await expect(card.getByRole('alertdialog')).toContainText('1 download is in progress');
  const clicked = Date.now();
  await card.getByRole('button', { name: 'Yes, stop sharing' }).click();
  await expect(card.getByText('This share was stopped.')).toBeVisible();
  const stoppedInDashboard = Date.now() - clicked;
  await expect(page2.getByText('This share has been stopped by the sender.')).toBeVisible();
  test.info().annotations.push({
    type: 'stop-latency',
    description: `dashboard saw the stop ${stoppedInDashboard} ms after the click`,
  });
  expect(stoppedInDashboard).toBeLessThan(3000);
  slow2.resume();
  expect(await slow2.finished).toBeLessThan(BIG);

  // -- the old link is dead; the other share is untouched
  const url = new URL(link);
  const id = url.pathname.split('/')[2] as string;
  const res = await page.request.get(`${url.origin}/api/s/${id}/info`);
  expect(res.status()).toBe(404);
  await card.getByRole('button', { name: 'Dismiss' }).click();
  await expect(page.getByRole('region', { name: 'Share starter' })).toBeVisible();
  await second.close();
});
