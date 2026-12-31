/**
 * Copies the text of a read-only input without the async Clipboard API (it is
 * restricted to secure contexts; AGENTS.md §2.8). Returns `false` when the
 * browser refuses, so the caller can tell the user to press Ctrl/Cmd+C: the
 * text stays selected.
 */
export function copyFromInput(input: HTMLInputElement | null): boolean {
  if (!input) return false;
  input.focus();
  input.select();
  input.setSelectionRange(0, input.value.length);
  try {
    return document.execCommand('copy');
  } catch {
    return false;
  }
}
