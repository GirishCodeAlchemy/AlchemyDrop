import { describe, expect, it } from 'vitest';
import { readToken } from './useGate';

describe('readToken', () => {
  it('reads a plain token', () => {
    expect(readToken('#k=abc_DEF-123')).toBe('abc_DEF-123');
  });

  it('ignores the certificate pin that HTTPS links carry after the token', () => {
    expect(readToken('#k=abc_DEF-123&fp=QUJDREVGRw')).toBe('abc_DEF-123');
    expect(readToken('#fp=QUJDREVGRw&k=abc')).toBe('abc');
  });

  it('returns null without a token', () => {
    expect(readToken('')).toBeNull();
    expect(readToken('#')).toBeNull();
    expect(readToken('#k=')).toBeNull();
    expect(readToken('#fp=abc')).toBeNull();
  });
});
