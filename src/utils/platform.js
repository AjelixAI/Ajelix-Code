/**
 * OS-aware label for revealing a local file or folder in the native file manager.
 */
export function revealFileLabel() {
  const platform = typeof navigator !== 'undefined'
    ? (navigator.platform || navigator.userAgent || '')
    : '';
  if (/mac/i.test(platform)) return 'Reveal in Finder';
  if (/linux/i.test(platform) && !/android/i.test(platform)) return 'Open in File Manager';
  return 'Open in Explorer';
}
