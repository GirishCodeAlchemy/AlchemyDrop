import { mapError, ApiError, describeError } from '../api/errors';
import { formatBytes, formatEta, formatRemaining, plural } from './format';
import { iconKind, previewKind, typeLabel } from './fileTypes';
import {
  baseName,
  breadcrumbs,
  browseUrl,
  decodeVpath,
  encodeVpath,
  isWithin,
  parentOf,
  parseLocation,
} from './vpath';

describe('formatters', () => {
  it('formats bytes', () => {
    expect(formatBytes(0)).toBe('0 B');
    expect(formatBytes(999)).toBe('999 B');
    expect(formatBytes(1000)).toBe('1 KB');
    expect(formatBytes(1500)).toBe('1.5 KB');
    expect(formatBytes(24_000_000)).toBe('24 MB');
    expect(formatBytes(125_400_000)).toBe('125 MB');
    expect(formatBytes(1_200_000_000)).toBe('1.2 GB');
    expect(formatBytes(null)).toBe('—');
    expect(formatBytes(-1)).toBe('—');
  });
  it('pluralises', () => {
    expect(plural(1, 'file')).toBe('1 file');
    expect(plural(3, 'folder')).toBe('3 folders');
    expect(plural(12345, 'item')).toBe('12,345 items');
  });
  it('formats remaining time and eta', () => {
    expect(formatRemaining(1000, 2000)).toBe('expired');
    expect(formatRemaining(31_000, 0)).toBe('31 s');
    expect(formatRemaining(5 * 60_000, 0)).toBe('5 min');
    expect(formatRemaining((3600 + 300) * 1000, 0)).toBe('1 h 5 min');
    expect(formatRemaining(72 * 3600 * 1000, 0)).toBe('3 days');
    expect(formatEta(65)).toBe('1:05');
    expect(formatEta(45_305)).toBe('12:35:05');
    expect(formatEta(null)).toBe('—');
  });
});

describe('file types', () => {
  it('classifies entries', () => {
    expect(iconKind({ kind: 'dir', name: 'x' })).toBe('folder');
    expect(iconKind({ kind: 'file', name: 'Financial_Data.xlsx' })).toBe('sheet');
    expect(typeLabel({ kind: 'file', name: 'Financial_Data.xlsx' })).toBe('Excel');
    expect(typeLabel({ kind: 'file', name: 'Annual_Report.pdf' })).toBe('PDF');
    expect(typeLabel({ kind: 'dir', name: 'Docs' })).toBe('Folder');
    expect(typeLabel({ kind: 'file', name: 'README' })).toBe('File');
    expect(typeLabel({ kind: 'file', name: 'x.bin' })).toBe('BIN');
  });
  it('mirrors the server preview allow-list', () => {
    expect(previewKind('a.PNG')).toBe('image');
    expect(previewKind('a.mov')).toBe('video');
    expect(previewKind('a.flac')).toBe('audio');
    expect(previewKind('a.pdf')).toBe('pdf');
    expect(previewKind('main.rs')).toBe('text');
    for (const n of ['a.html', 'a.svg', 'a.xml', 'a.js', 'a.exe', 'noext']) {
      expect(previewKind(n)).toBeNull();
    }
  });
});

describe('vpath encoding', () => {
  const cases = [
    'a',
    'a/b/c',
    'with space/file name.txt',
    'hash#tag/100%/q?x=1',
    'été/日本語/emoji 🎉.txt',
    'a+b/c&d=e',
    'quote\'"/back\\slash',
  ];
  it('round-trips awkward names', () => {
    for (const v of cases) {
      expect(decodeVpath(encodeVpath(v))).toBe(v);
      const url = browseUrl('share1', v);
      expect(url).not.toMatch(/[#?]/);
      expect(parseLocation(url)).toEqual({ shareId: 'share1', vpath: v });
    }
  });
  it('handles the root and malformed input', () => {
    expect(browseUrl('s', '')).toBe('/s/s/browse');
    expect(parseLocation('/s/s/browse')).toEqual({ shareId: 's', vpath: '' });
    expect(parseLocation('/s/s')).toEqual({ shareId: 's', vpath: '' });
    expect(parseLocation('/s/s/browse/')).toEqual({ shareId: 's', vpath: '' });
    expect(parseLocation('/s/s/browse/%E0%A4%A')).toEqual({ shareId: 's', vpath: '' });
    expect(parseLocation('/other')).toEqual({ shareId: null, vpath: '' });
  });
  it('helpers', () => {
    expect(parentOf('a/b/c')).toBe('a/b');
    expect(parentOf('a')).toBe('');
    expect(baseName('a/b/c.txt')).toBe('c.txt');
    expect(breadcrumbs('a/b').map((c) => c.vpath)).toEqual(['', 'a', 'a/b']);
    expect(isWithin('a/b', 'a')).toBe(true);
    expect(isWithin('ab', 'a')).toBe(false);
    expect(isWithin('x', '')).toBe(true);
  });
});

describe('error mapping', () => {
  it('maps codes and statuses', () => {
    expect(mapError(404, 'not_found', undefined, null)).toEqual({ kind: 'not_found' });
    expect(mapError(404, undefined, undefined, null)).toEqual({ kind: 'not_found' });
    expect(mapError(401, 'password_required', undefined, null).kind).toBe('password_required');
    expect(mapError(401, 'invalid_password', undefined, null).kind).toBe('invalid_password');
    expect(mapError(429, 'rate_limited', undefined, '30')).toEqual({
      kind: 'rate_limited',
      retryAfterSeconds: 30,
    });
    expect(mapError(503, 'busy', undefined, '2')).toEqual({ kind: 'busy', retryAfterSeconds: 2 });
    expect(mapError(409, 'stale_cursor', undefined, null).kind).toBe('stale_cursor');
    expect(mapError(415, 'preview_unsupported', undefined, null).kind).toBe('preview_unsupported');
    expect(mapError(500, 'internal', 'boom', null)).toEqual({
      kind: 'server',
      status: 500,
      message: 'boom',
    });
  });
  it('ApiError carries a readable message', () => {
    const e = new ApiError({ kind: 'network' });
    expect(e.message).toBe(describeError({ kind: 'network' }));
  });
});
