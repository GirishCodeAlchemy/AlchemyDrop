import { mkdirSync, mkdtempSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

/** 1×1 red PNG. */
const PNG_1X1 = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==',
  'base64',
);

/** A valid mono 8-bit 8 kHz WAV of `seconds` seconds (a quiet tone). */
function wav(seconds: number): Buffer {
  const rate = 8000;
  const n = rate * seconds;
  const data = Buffer.alloc(n);
  for (let i = 0; i < n; i += 1)
    data[i] = 128 + Math.round(20 * Math.sin((i / rate) * 2 * Math.PI * 440));
  const head = Buffer.alloc(44);
  head.write('RIFF', 0);
  head.writeUInt32LE(36 + n, 4);
  head.write('WAVEfmt ', 8);
  head.writeUInt32LE(16, 16);
  head.writeUInt16LE(1, 20); // PCM
  head.writeUInt16LE(1, 22); // mono
  head.writeUInt32LE(rate, 24);
  head.writeUInt32LE(rate, 28);
  head.writeUInt16LE(1, 32);
  head.writeUInt16LE(8, 34);
  head.write('data', 36);
  head.writeUInt32LE(n, 40);
  return Buffer.concat([head, data]);
}

export interface Fixture {
  dir: string;
  /** Top-level paths passed to `alchemydrop share`. */
  roots: string[];
  files5: string;
}

/** Builds the share fixture used by every E2E test. */
export function buildFixture(): Fixture {
  const dir = mkdtempSync(join(tmpdir(), 'ad-e2e-'));
  const w = (rel: string, data: string | Buffer) => {
    const p = join(dir, rel);
    mkdirSync(join(p, '..'), { recursive: true });
    writeFileSync(p, data);
  };

  w('Project Documents/Specs/Deep/spec-final.txt', 'the deepest file\n');
  w('Project Documents/Annual_Report.pdf', Buffer.alloc(24_000, 1));
  w('Project Documents/notes.txt', 'line one\nline two\n');
  w('Presentations/deck-1.bin', Buffer.alloc(4_000, 2));
  w('photos/pixel.png', PNG_1X1);
  w('media/tone.wav', wav(3));
  w('files5/f1.txt', 'x'.repeat(100));
  w('files5/f2.txt', 'x'.repeat(100));
  w('files5/f3.txt', 'x'.repeat(100));
  w('files5/f4.txt', 'x'.repeat(100));
  w('files5/f5.txt', 'x'.repeat(100));
  w('sizes/s1.bin', Buffer.alloc(1000));
  w('sizes/s2.bin', Buffer.alloc(3000));
  w('sizes/s3.bin', Buffer.alloc(2000));
  w('unsafe/page.html', '<script>document.title="pwned"</script>');
  w('unsafe/logo.svg', '<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>');
  w('Financial_Data.xlsx', Buffer.alloc(5_000, 3));
  w('.env', 'SECRET=1'); // hidden: must never show up

  // 50,000-entry folder for the performance test.
  mkdirSync(join(dir, 'big'));
  for (let i = 0; i < 50_000; i += 1) {
    writeFileSync(join(dir, 'big', `file-${String(i).padStart(5, '0')}.txt`), '');
  }

  const roots = [
    'Project Documents',
    'Presentations',
    'photos',
    'media',
    'files5',
    'sizes',
    'unsafe',
    'big',
    'Financial_Data.xlsx',
  ].map((n) => join(dir, n));
  return { dir, roots, files5: join(dir, 'files5') };
}
