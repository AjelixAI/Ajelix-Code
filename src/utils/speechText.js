// Convert chat markdown/HTML into text that sounds natural when read aloud.
// Keeps visible prose and file names; removes markup, URLs and hidden wrappers.
export function toSpeechText(value) {
  let s = String(value || '');
  // Hidden platform wrappers and code are not spoken prose.
  s = s.replace(/<system-reminder>[\s\S]*?<\/system-reminder>/gi, ' ');
  s = s.replace(/```[\s\S]*?```/g, ' ');
  s = s.replace(/`([^`]+)`/g, '$1');
  // HTML tags disappear; their text remains.
  s = s.replace(/<[^>]*>/g, ' ');
  // Markdown images/links keep the visible label, never the destination.
  s = s.replace(/!\[([^\]]*)\]\([^)]+\)/g, '$1');
  s = s.replace(/\[([^\]]+)\]\([^)]+\)/g, '$1');
  // Raw URLs are not meaningful to listen to.
  s = s.replace(/https?:\/\/\S+/gi, ' ');
  // Workspace paths become the file name the user recognizes.
  s = s.replace(/(?:\/mnt\/[^\s)]+)/g, (path) => path.split('/').pop() || path);
  // Headings, quotes, list markers and horizontal rules.
  s = s.replace(/^\s{0,3}#{1,6}\s+/gm, '');
  s = s.replace(/^\s{0,3}>\s?/gm, '');
  s = s.replace(/^\s*[-*+]\s+/gm, '');
  s = s.replace(/^\s*\d+\.\s+/gm, '');
  s = s.replace(/^\s*[-*_]{3,}\s*$/gm, '');
  // Markdown table/emphasis/math delimiters.
  s = s.replace(/[*_~|]/g, '');
  s = s.replace(/[$\\{}]/g, ' ');
  // Common HTML entities (DOMParser is unnecessary for this small set).
  const entities = { '&amp;': '&', '&lt;': '<', '&gt;': '>', '&quot;': '"', '&#39;': "'", '&nbsp;': ' ' };
  for (const [entity, text] of Object.entries(entities)) s = s.replaceAll(entity, text);
  s = s.replace(/&#(\d+);/g, (_, n) => String.fromCodePoint(Number(n)));
  return s.replace(/\s+/g, ' ').trim();
}
