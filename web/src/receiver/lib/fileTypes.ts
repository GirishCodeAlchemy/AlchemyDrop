import type { EntryDto } from '@shared/api/generated/EntryDto';

export type IconKind =
  | 'folder'
  | 'pdf'
  | 'sheet'
  | 'doc'
  | 'slides'
  | 'image'
  | 'video'
  | 'audio'
  | 'archive'
  | 'code'
  | 'text'
  | 'file';

/** What the preview drawer can show; mirrors `core::transfer::preview_type`. */
export type PreviewKind = 'image' | 'video' | 'audio' | 'pdf' | 'text';

const IMAGE = new Set(['png', 'jpg', 'jpeg', 'gif', 'webp', 'avif', 'bmp']);
const VIDEO = new Set(['mp4', 'm4v', 'webm', 'mov']);
const AUDIO = new Set(['mp3', 'm4a', 'ogg', 'oga', 'opus', 'wav', 'flac', 'weba']);
const TEXT = new Set([
  'txt',
  'md',
  'markdown',
  'log',
  'csv',
  'tsv',
  'json',
  'jsonl',
  'yaml',
  'yml',
  'toml',
  'ini',
  'cfg',
  'conf',
  'env',
  'properties',
  'rs',
  'py',
  'ts',
  'tsx',
  'jsx',
  'java',
  'kt',
  'go',
  'c',
  'h',
  'cc',
  'cpp',
  'hpp',
  'cs',
  'rb',
  'php',
  'sh',
  'bash',
  'zsh',
  'fish',
  'ps1',
  'bat',
  'sql',
  'css',
  'scss',
  'less',
  'lua',
  'swift',
  'r',
  'pl',
  'gradle',
  'makefile',
  'dockerfile',
  'tex',
  'diff',
  'patch',
  'gitignore',
  'lock',
]);
const CODE = new Set([
  'rs',
  'py',
  'ts',
  'tsx',
  'jsx',
  'js',
  'mjs',
  'java',
  'kt',
  'go',
  'c',
  'h',
  'cc',
  'cpp',
  'hpp',
  'cs',
  'rb',
  'php',
  'sh',
  'bash',
  'zsh',
  'sql',
  'css',
  'scss',
  'html',
  'htm',
  'xml',
  'json',
  'yaml',
  'yml',
  'toml',
  'swift',
  'lua',
]);
const ARCHIVE = new Set(['zip', 'tar', 'gz', 'tgz', 'bz2', 'xz', '7z', 'rar', 'dmg', 'iso']);

/** Lower-case extension without the dot, or `''`. */
export function extensionOf(name: string): string {
  const i = name.lastIndexOf('.');
  return i <= 0 || i === name.length - 1 ? '' : name.slice(i + 1).toLowerCase();
}

/** Which previewer applies to `name`, if any. */
export function previewKind(name: string): PreviewKind | null {
  const ext = extensionOf(name);
  if (IMAGE.has(ext)) return 'image';
  if (VIDEO.has(ext)) return 'video';
  if (AUDIO.has(ext)) return 'audio';
  if (ext === 'pdf') return 'pdf';
  if (TEXT.has(ext)) return 'text';
  return null;
}

/** Icon family for an entry. */
export function iconKind(entry: Pick<EntryDto, 'kind' | 'name'>): IconKind {
  if (entry.kind === 'dir') return 'folder';
  const ext = extensionOf(entry.name);
  if (ext === 'pdf') return 'pdf';
  if (['xls', 'xlsx', 'csv', 'tsv', 'ods', 'numbers'].includes(ext)) return 'sheet';
  if (['doc', 'docx', 'odt', 'rtf', 'pages'].includes(ext)) return 'doc';
  if (['ppt', 'pptx', 'odp', 'key'].includes(ext)) return 'slides';
  if (IMAGE.has(ext) || ['svg', 'heic', 'tiff', 'ico'].includes(ext)) return 'image';
  if (VIDEO.has(ext) || ['mkv', 'avi', 'wmv', 'flv'].includes(ext)) return 'video';
  if (AUDIO.has(ext) || ['aac', 'aiff'].includes(ext)) return 'audio';
  if (ARCHIVE.has(ext)) return 'archive';
  if (CODE.has(ext)) return 'code';
  if (TEXT.has(ext)) return 'text';
  return 'file';
}

/** Short type label shown in the table, e.g. `Folder`, `PDF`, `Excel`. */
export function typeLabel(entry: Pick<EntryDto, 'kind' | 'name'>): string {
  if (entry.kind === 'dir') return 'Folder';
  const ext = extensionOf(entry.name);
  const kind = iconKind(entry);
  switch (kind) {
    case 'pdf':
      return 'PDF';
    case 'sheet':
      return ext === 'csv' || ext === 'tsv' ? ext.toUpperCase() : 'Excel';
    case 'doc':
      return 'Word';
    case 'slides':
      return 'PowerPoint';
    case 'image':
      return 'Image';
    case 'video':
      return 'Video';
    case 'audio':
      return 'Audio';
    case 'archive':
      return 'Archive';
    case 'code':
      return 'Code';
    case 'text':
      return 'Text';
    default:
      return ext ? ext.toUpperCase() : 'File';
  }
}
