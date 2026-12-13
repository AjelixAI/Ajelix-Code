/**
 * Paths as a user should see them.
 *
 * Three transformations, each removing something that only exists for the
 * operating system:
 *
 *  - `\\?\` is Windows' verbatim prefix. It tells the API "take this path
 *    literally, do not parse it", and Rust's `canonicalize()` returns it for
 *    every path it resolves. It is meaningless to a person and it reads like
 *    corruption, so it is stripped wherever a path is DISPLAYED.
 *  - The user's home directory is abbreviated to `~`, the convention every
 *    shell and file manager uses.
 *  - Backslashes are shown as forward slashes: one separator in the UI, and it
 *    keeps paths readable in monospace without escaping.
 *
 * Never use this to BUILD a path. Only to render one.
 */

const VERBATIM = /^\\\\\?\\/;

/** Full path, cleaned for display. */
export function prettyPath(path, homeDir = '') {
  if (!path) return '';
  let clean = String(path).replace(VERBATIM, '').replace(/[\\/]+$/, '');
  const home = String(homeDir || '').replace(VERBATIM, '').replace(/[\\/]+$/, '');
  if (home && clean.toLowerCase().startsWith(home.toLowerCase())) {
    clean = '~' + clean.slice(home.length);
  }
  return clean.replace(/\\/g, '/').replace(/\/+$/, '');
}

/**
 * The path with the last segment removed — for a row whose own title already
 * names that segment, so repeating it wastes the only width that matters.
 */
export function prettyPathParent(path, homeDir = '') {
  const clean = prettyPath(path, homeDir);
  const cut = clean.lastIndexOf('/');
  return cut > 0 ? clean.slice(0, cut) : clean;
}

/** Just the final segment. */
export function pathLeaf(path) {
  if (!path) return '';
  return String(path).replace(VERBATIM, '').replace(/[\\/]+$/, '').split(/[\\/]/).pop() || '';
}
