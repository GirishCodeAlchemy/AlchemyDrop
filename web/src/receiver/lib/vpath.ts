/**
 * Virtual paths ↔ URLs.
 *
 * The explorer URL is `/s/<share>/browse/<vpath>` where every vpath segment is
 * percent-encoded individually, so `#`, `%`, `?`, spaces and unicode survive.
 */

/** Encodes a vpath (`a/b c/#x`) into URL path segments. */
export function encodeVpath(vpath: string): string {
  return vpath === '' ? '' : vpath.split('/').map(encodeURIComponent).join('/');
}

/** Inverse of [`encodeVpath`]. Malformed escapes fall back to the empty root. */
export function decodeVpath(encoded: string): string {
  if (encoded === '') return '';
  try {
    return encoded
      .split('/')
      .filter((s) => s !== '')
      .map(decodeURIComponent)
      .join('/');
  } catch {
    return '';
  }
}

/** Address of the folder `vpath` inside `shareId`. */
export function browseUrl(shareId: string, vpath: string): string {
  const base = `/s/${encodeURIComponent(shareId)}/browse`;
  return vpath === '' ? base : `${base}/${encodeVpath(vpath)}`;
}

export interface Location {
  shareId: string | null;
  vpath: string;
}

/** Parses `/s/<id>` and `/s/<id>/browse/<vpath>`. */
export function parseLocation(pathname: string): Location {
  const m = /^\/s\/([^/]+)(?:\/browse(?:\/(.*))?)?\/?$/.exec(pathname);
  if (!m?.[1]) return { shareId: null, vpath: '' };
  let shareId: string;
  try {
    shareId = decodeURIComponent(m[1]);
  } catch {
    return { shareId: null, vpath: '' };
  }
  return { shareId, vpath: decodeVpath(m[2] ?? '') };
}

/** Parent folder of `vpath` (`''` for top-level entries and the root). */
export function parentOf(vpath: string): string {
  const i = vpath.lastIndexOf('/');
  return i < 0 ? '' : vpath.slice(0, i);
}

/** Last segment of `vpath`. */
export function baseName(vpath: string): string {
  const i = vpath.lastIndexOf('/');
  return i < 0 ? vpath : vpath.slice(i + 1);
}

export interface Crumb {
  label: string;
  vpath: string;
}

/** Breadcrumb trail from the root to `vpath`. */
export function breadcrumbs(vpath: string): Crumb[] {
  const crumbs: Crumb[] = [{ label: 'Shared files', vpath: '' }];
  let acc = '';
  for (const seg of vpath.split('/').filter((s) => s !== '')) {
    acc = acc === '' ? seg : `${acc}/${seg}`;
    crumbs.push({ label: seg, vpath: acc });
  }
  return crumbs;
}

/** True if `child` is `ancestor` or lives below it. */
export function isWithin(child: string, ancestor: string): boolean {
  return ancestor === '' || child === ancestor || child.startsWith(`${ancestor}/`);
}
