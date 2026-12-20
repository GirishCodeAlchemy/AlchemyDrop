import { describe, expect, it } from 'vitest';
import type { EntryDto } from '@shared/api/generated/EntryDto';
import { metaLine } from './FileList';

const file = (extra: Partial<EntryDto> = {}): EntryDto => ({
  name: 'a.txt',
  vpath: 'a.txt',
  kind: 'file',
  size: 1024,
  ...extra,
});

describe('metaLine', () => {
  it('does not mention the cloud for an ordinary file', () => {
    expect(metaLine(file())).not.toMatch(/cloud/i);
  });

  it('marks a cloud placeholder file', () => {
    expect(metaLine(file({ cloud: true }))).toMatch(/Cloud file$/);
  });

  it('treats an explicit false like an absent flag', () => {
    expect(metaLine(file({ cloud: false }))).not.toMatch(/cloud/i);
  });
});
