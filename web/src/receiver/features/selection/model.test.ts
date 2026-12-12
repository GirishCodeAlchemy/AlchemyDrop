import {
  checkState,
  clear,
  coveringFolder,
  emptySelection,
  filesOnly,
  refreshSizes,
  remove,
  selectAll,
  selectOnly,
  selectRange,
  summarize,
  toggle,
  type SelItem,
} from './model';

const file = (vpath: string, size = 10): SelItem => ({
  vpath,
  name: vpath.split('/').pop() ?? vpath,
  kind: 'file',
  size,
});
const dir = (vpath: string, size?: number): SelItem => ({
  vpath,
  name: vpath.split('/').pop() ?? vpath,
  kind: 'dir',
  ...(size === undefined ? {} : { size }),
});
const keys = (s: { items: ReadonlyMap<string, SelItem> }) => [...s.items.keys()].sort();

describe('selection model', () => {
  it('toggles a file on and off', () => {
    const a = toggle(emptySelection, file('a'));
    expect(keys(a)).toEqual(['a']);
    expect(keys(toggle(a, file('a')))).toEqual([]);
  });

  it('plain click replaces the selection', () => {
    const s = toggle(toggle(emptySelection, file('a')), file('b'));
    expect(keys(selectOnly(s, file('c')))).toEqual(['c']);
  });

  it('range select is inclusive and works in both directions', () => {
    const list = ['a', 'b', 'c', 'd', 'e'].map((n) => file(n));
    const s1 = selectRange(toggle(emptySelection, list[1] as SelItem), list, list[3] as SelItem);
    expect(keys(s1)).toEqual(['b', 'c', 'd']);
    const s2 = selectRange(toggle(emptySelection, list[3] as SelItem), list, list[0] as SelItem);
    expect(keys(s2)).toEqual(['a', 'b', 'c', 'd']);
  });

  it('range select without an anchor selects just the target', () => {
    const list = ['a', 'b', 'c'].map((n) => file(n));
    expect(keys(selectRange(emptySelection, list, list[2] as SelItem))).toEqual(['c']);
  });

  it('range select adds to an existing selection (ctrl+shift)', () => {
    const list = ['a', 'b', 'c', 'd', 'e'].map((n) => file(n));
    let s = toggle(emptySelection, list[0] as SelItem);
    s = toggle(s, list[4] as SelItem);
    s = selectRange(s, list, list[2] as SelItem); // anchor is e
    expect(keys(s)).toEqual(['a', 'c', 'd', 'e']);
  });

  it('selecting a folder covers its descendants', () => {
    const s = toggle(emptySelection, dir('photos'));
    expect(coveringFolder(s, 'photos/2024/a.jpg')).toBe('photos');
    expect(checkState(s, file('photos/a.jpg'))).toBe('indeterminate');
    expect(checkState(s, dir('photos'))).toBe('checked');
    expect(checkState(s, file('other/a.jpg'))).toBe('unchecked');
  });

  it('selecting a child of a selected folder is a no-op', () => {
    const s = toggle(emptySelection, dir('photos'));
    expect(toggle(s, file('photos/a.jpg'))).toBe(s);
  });

  it('selecting a folder removes already selected descendants', () => {
    let s = toggle(emptySelection, file('photos/a.jpg'));
    s = toggle(s, file('photos/sub/b.jpg'));
    s = toggle(s, file('other.txt'));
    s = toggle(s, dir('photos'));
    expect(keys(s)).toEqual(['other.txt', 'photos']);
  });

  it('a folder with a selected descendant shows as indeterminate', () => {
    const s = toggle(emptySelection, file('photos/a.jpg'));
    expect(checkState(s, dir('photos'))).toBe('indeterminate');
    expect(checkState(s, dir('photoshop'))).toBe('unchecked');
  });

  it('folder names that are prefixes of each other do not cover each other', () => {
    const s = toggle(emptySelection, dir('photo'));
    expect(coveringFolder(s, 'photos/a.jpg')).toBeNull();
    expect(toggle(s, file('photos/a.jpg')).items.size).toBe(2);
  });

  it('unselecting a covering folder releases its children', () => {
    let s = toggle(emptySelection, dir('photos'));
    s = toggle(s, dir('photos'));
    expect(checkState(s, file('photos/a.jpg'))).toBe('unchecked');
  });

  it('select all skips covered items and keeps the rest', () => {
    const s0 = toggle(emptySelection, dir('d'));
    const s = selectAll(s0, [dir('d'), file('d/x'), file('y'), file('z')]);
    expect(keys(s)).toEqual(['d', 'y', 'z']);
  });

  it('selection survives "navigation" (it is plain state keyed by vpath)', () => {
    let s = toggle(emptySelection, file('a/one'));
    s = toggle(s, file('b/two')); // later, in another folder
    expect(keys(s)).toEqual(['a/one', 'b/two']);
  });

  it('clear and remove', () => {
    const s = toggle(toggle(emptySelection, file('a')), file('b'));
    expect(keys(remove(s, 'a'))).toEqual(['b']);
    expect(remove(s, 'zzz')).toBe(s);
    expect(clear().items.size).toBe(0);
  });

  it('summary counts files and folders and sums known sizes', () => {
    let s = toggle(emptySelection, file('a', 100));
    s = toggle(s, file('b', 50));
    s = toggle(s, dir('d', 1000));
    expect(summarize(s)).toEqual({ files: 2, folders: 1, bytes: 1150 });
    expect(filesOnly(s)).toBe(false);
    expect(filesOnly(remove(s, 'd'))).toBe(true);
    expect(filesOnly(emptySelection)).toBe(false);
  });

  it('summary reports unknown bytes while a folder size is missing, then fills in', () => {
    let s = toggle(emptySelection, file('a', 100));
    s = toggle(s, dir('d'));
    expect(summarize(s).bytes).toBeNull();
    s = refreshSizes(s, [dir('d', 900)]);
    expect(summarize(s).bytes).toBe(1000);
  });

  it('refreshSizes returns the same state when nothing changed', () => {
    const s = toggle(emptySelection, file('a', 100));
    expect(refreshSizes(s, [file('a', 100), file('zzz', 1)])).toBe(s);
  });
});
