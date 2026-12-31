import type { PathProblem } from './TauriAdminClient';

/** One sentence for a dropped or chosen path that cannot be shared. */
export function describeProblem(p: PathProblem): string {
  const name = p.name === '' ? 'These items' : `“${p.name}”`;
  switch (p.code) {
    case 'hidden_or_symlink_root':
      return `${name} is hidden or a shortcut (symbolic link) and can't be shared.`;
    case 'invalid_path':
      return `${name} can't be shared: it was not found, can't be read, or is not a regular file or folder.`;
    case 'bad_request':
      return p.message === ''
        ? `${name} can't be shared.`
        : `${name} can't be shared: ${p.message}`;
    default:
      return p.message === '' ? `${name} can't be shared.` : p.message;
  }
}
