// Monaco language id for a preview file's ext/type — the only mapping the
// editor wrapper needs. Unmapped ids pass through (Monaco falls back to
// plaintext gracefully). Mirrors the B2C require-config language list,
// trimmed to what the preview can actually open.
export function monacoLanguageOf(ext, type) {
  const e = String(ext || '').toLowerCase();
  const map = {
    js: 'javascript', mjs: 'javascript', cjs: 'javascript', jsx: 'javascript',
    ts: 'typescript', tsx: 'typescript',
    py: 'python', pyw: 'python', rb: 'ruby', php: 'php', java: 'java',
    c: 'c', h: 'c', cpp: 'cpp', hpp: 'cpp', cs: 'csharp', go: 'go', rs: 'rust',
    swift: 'swift', kt: 'kotlin', dart: 'dart', lua: 'lua', pl: 'perl', r: 'r',
    sql: 'sql', sh: 'shell', bash: 'shell', zsh: 'shell', ps1: 'powershell',
    bat: 'bat', yaml: 'yaml', yml: 'yaml', toml: 'ini', ini: 'ini',
    html: 'html', htm: 'html', xml: 'xml', svg: 'xml', css: 'css',
    scss: 'scss', less: 'less', md: 'markdown', markdown: 'markdown',
    json: 'json', csv: 'plaintext', tsv: 'plaintext',
    dockerfile: 'dockerfile', tf: 'hcl', hcl: 'hcl', groovy: 'groovy',
    makefile: 'makefile', vue: 'html', svelte: 'html',
  };
  if (map[e]) return map[e];
  if (e === 'tex' || e === 'latex') return 'plaintext';
  return type === 'text' ? 'plaintext' : (e || 'plaintext');
}
