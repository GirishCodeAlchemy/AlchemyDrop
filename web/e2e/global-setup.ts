import { chromium, type FullConfig } from '@playwright/test';
import { spawn, spawnSync, type ChildProcess } from 'node:child_process';
import { mkdirSync, rmSync } from 'node:fs';
import { homedir } from 'node:os';
import { join, resolve } from 'node:path';
import { buildFixture } from './fixture';

const REPO = resolve(import.meta.dirname, '..', '..');
const BIN = join(
  REPO,
  'target',
  'debug',
  process.platform === 'win32' ? 'alchemydrop.exe' : 'alchemydrop',
);

function build(): void {
  const cargo = join(homedir(), '.cargo', 'bin', 'cargo');
  const res = spawnSync(
    existsCargo(cargo) ? cargo : 'cargo',
    ['build', '-p', 'alchemydrop-cli', '--no-default-features', '--features', 'tls'],
    { cwd: REPO, stdio: 'inherit' },
  );
  if (res.status !== 0) throw new Error('cargo build failed');
}

function existsCargo(p: string): boolean {
  return spawnSync(p, ['--version']).status === 0;
}

interface Started {
  child: ChildProcess;
  url: string;
}

function start(paths: string[], port: number, password?: string): Promise<Started> {
  return new Promise((resolveStart, reject) => {
    const args = [
      'share',
      ...paths,
      '--bind',
      '127.0.0.1',
      '--port',
      String(port),
      '--admin-port',
      '0',
    ];
    if (password) args.push('--password');
    const child = spawn(BIN, args, {
      env: { ...process.env, ALCHEMYDROP_LOGIN_RATE: '10000' },
      stdio: ['pipe', 'pipe', 'inherit'],
    });
    if (password) child.stdin.write(`${password}\n`);
    child.stdin.end();
    let buf = '';
    const timer = setTimeout(() => reject(new Error(`server did not start: ${buf}`)), 30_000);
    child.stdout.on('data', (chunk: Buffer) => {
      buf += chunk.toString();
      const m = /URL:\s+(http:\/\/\S+)/.exec(buf);
      if (m?.[1] && buf.includes('Press Ctrl+C')) {
        clearTimeout(timer);
        resolveStart({ child, url: m[1] });
      }
    });
    child.on('exit', (code) => reject(new Error(`server exited early (${String(code)}): ${buf}`)));
  });
}

export default async function globalSetup(config: FullConfig): Promise<() => Promise<void>> {
  build();
  const port = Number(process.env.AD_E2E_PORT ?? 47950);
  const fixture = buildFixture();
  const main = await start(fixture.roots, port);
  const locked = await start([fixture.files5], port + 1, 'e2e-password');

  const parse = (url: string) => {
    const m = /^(http:\/\/[^/]+)\/s\/([^#]+)#k=(.+)$/.exec(url);
    if (!m) throw new Error(`unexpected share URL ${url}`);
    return { base: m[1] as string, id: m[2] as string, token: m[3] as string };
  };
  const a = parse(main.url);
  const b = parse(locked.url);
  Object.assign(process.env, {
    AD_E2E_BASE: a.base,
    AD_E2E_ID: a.id,
    AD_E2E_TOKEN: a.token,
    AD_E2E_PW_BASE: b.base,
    AD_E2E_PW_ID: b.id,
    AD_E2E_PW_TOKEN: b.token,
    AD_E2E_PASSWORD: 'e2e-password',
  });

  // One real login per run; every project reuses the session cookie.
  mkdirSync(join(import.meta.dirname, '.auth'), { recursive: true });
  const browser = await chromium.launch();
  const context = await browser.newContext();
  const page = await context.newPage();
  await page.goto(main.url);
  await page.getByRole('grid').waitFor();
  await context.storageState({ path: join(import.meta.dirname, '.auth', 'state.json') });
  await browser.close();
  void config;

  return async () => {
    await Promise.resolve();
    main.child.kill();
    locked.child.kill();
    rmSync(fixture.dir, { recursive: true, force: true });
  };
}
