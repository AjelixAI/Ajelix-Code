// fileIcon.js — ONE icon system shared by the workspace panel, the preview
// header and prose chips. ~205 extensions → 13 kinds. Icons are PIXEL-SET
// 24×24 stroke paths (feather-grade grid: 2px stroke, round caps, key
// geometry snapped to the integer/half lattice) so they render crisply at
// 14px, 20px, 28px and 56px with no fractional-pixel blur. The file-page
// silhouette is shared; a per-kind DETAIL overlay distinguishes types.

function ext(name) {
  const p = name.lastIndexOf('.');
  return p > 0 ? name.slice(p + 1).toLowerCase() : '';
}

// ─── kind → tint (Tailwind classes; chips consume the hex mirror below) ───
const ICON_COLOR = {
  sheet: 'text-emerald-600', doc: 'text-blue-600', pdf: 'text-red-600',
  img: 'text-violet-600', video: 'text-pink-600', audio: 'text-amber-600',
  archive: 'text-orange-600', code: 'text-main-500', bin: 'text-gray-600',
  deck: 'text-orange-500',
  txt: 'text-gray-600', md: 'text-violet-600',
  file: 'text-gray-400',
};

// Concrete hex mirror for inline style consumers (prose chips' --pill-accent).
const TINT_HEX = {
  sheet: '#059669', doc: '#2563eb', pdf: '#dc2626',
  img: '#7c3aed', video: '#db2777', audio: '#d97706',
  archive: '#ea580c', code: '#715cf7', bin: '#4b5563',
  deck: '#f97316',
  txt: '#4b5563', md: '#7c3aed',
  file: '#9ca3af',
};

const KIND_MAP = {
  /* code + config: matches the FilePreview viewer's CODE list 1:1 so every
     kind the viewer can render ALSO has its panel glyph, plus common extras */
  ...Object.fromEntries(['js','jsx','ts','tsx','mjs','cjs','py','pyw','java','c','h','cpp','hpp','cs','go','rs','rb','php','swift','kt','kts','sh','bash','zsh','ps1','bat','cmd','sql','css','scss','less','sass','vue','svelte','astro','dart','lua','r','pl','pm','t','tf','tfvars','hcl','groovy','gradle','kts','makefile','mk','dockerfile','containerfile','gitignore','editorconfig','properties','ini','cfg','conf','env','lock','rslib','prisma','graphql','gql','proto','ddl','twig','erb','ejs','hbs','razor','cshtml','vb','fs','fsi','ex','exs','erl','hrl','hs','scala','clj','cljs','elm','jl','d','m','mm','f','f90','pas','asm','s','v','sv','vhd','coffee','litcoffee','pug','jade','slim','haml'].map(k => [k, 'code'])),
  /* data-interchange */
  ...Object.fromEntries(['json','json5','jsonc','xml','yml','yaml','toml','csv2','tsv'].map(k => [k, 'code'])),
  ...Object.fromEntries(['ndjson','jsonl'].map(k => [k, 'sheet'])),
  ...Object.fromEntries(['png','jpg','jpeg','gif','webp','bmp','ico','tiff','tif','avif','svg','heic','heif','jp2','jxl','psd','ai','xcf'].map(k => [k, 'img'])),
  ...Object.fromEntries(['mp4','webm','mov','avi','mkv','m4v','ogv','3gp','flv','wmv','mpg','mpeg','m4p'].map(k => [k, 'video'])),
  ...Object.fromEntries(['mp3','wav','ogg','oga','m4a','flac','aac','opus','wma','aiff','aif','mid','midi','amr'].map(k => [k, 'audio'])),
  pdf: 'pdf',
  ...Object.fromEntries(['csv','xlsx','xls','xlsm','xlsx-bak','ods','tsv'].map(k => [k, 'sheet'])),
  ...Object.fromEntries(['docx','doc','rtf','odt','pages','epub','mobi'].map(k => [k, 'doc'])),
  ...Object.fromEntries(['pptx','ppt','key','odp'].map(k => [k, 'deck'])),
  txt: 'txt',
  ...Object.fromEntries(['md','markdown'].map(k => [k, 'md'])),
  ...Object.fromEntries(['zip','rar','7z','tar','gz','tgz','bz2','xz','zst','iso','dmg','apk','jar'].map(k => [k, 'archive'])),
  /* binaries & disk: same package glyph, darker gray to read 'not a document' */
  ...Object.fromEntries(['exe','dll','so','dylib','bin','msi','deb','rpm','app','pkg','class','pyc','wasm'].map(k => [k, 'bin'])),
};

function kindOf(name) { return KIND_MAP[ext(name)] || 'file'; }
function iconColorOf(name) { return ICON_COLOR[kindOf(name)]; }

// ─── geometry ───
// Paper kinds render as COLOR-FILLED pages (currentColor) + knockout white
// detail + fold notch — the file-manager badge pattern that stays legible at
// 14-20px because color identifies the type before shape does.
const PAGE_FILL =
  '<path fill="currentColor" stroke="none" d="M14.5 2H6.5a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h11a2 2 0 0 0 2-2V7.9z"/>' +
  '<path fill="currentColor" stroke="none" fill-opacity=".8" d="M14.5 2v3.9a2 2 0 0 0 2 2H19.5z"/>';

const KIND_ART = {
  txt:    '<g stroke="#fff" stroke-width="1.5" stroke-linecap="round" fill="none" opacity=".92"><line x1="8.5" y1="12" x2="15.5" y2="12"/><line x1="8.5" y1="15.5" x2="13.5" y2="15.5"/></g>',
  md:     '<g fill="#fff" font-family="sans-serif" font-size="6.5" font-weight="700"><text x="7.5" y="16.6">M</text></g><g stroke="#fff" stroke-width="1.2" fill="none" stroke-linecap="round"><path d="M15 13v3l1.8-3 1.6 3v-3"/></g>',
  doc:    '<g stroke="#fff" stroke-width="1.5" stroke-linecap="round" fill="none" opacity=".92"><line x1="8.5" y1="11" x2="15.5" y2="11"/><line x1="8.5" y1="13.5" x2="15.5" y2="13.5"/><line x1="8.5" y1="16" x2="12.5" y2="16"/></g>',
  pdf:    '<g stroke="#fff" stroke-width="1.5" stroke-linecap="round" fill="none" opacity=".95"><line x1="8.5" y1="10.5" x2="15.5" y2="10.5"/><line x1="8.5" y1="12.5" x2="15.5" y2="12.5"/><line x1="8.5" y1="14.5" x2="15.5" y2="14.5"/><line x1="8.5" y1="16.5" x2="12.5" y2="16.5"/></g>',
  sheet:  '<g stroke="#fff" stroke-width="1.2" fill="none" opacity=".95"><rect x="7.75" y="10.25" width="8.5" height="7.5"/><line x1="7.75" y1="14" x2="16.25" y2="14"/><line x1="12" y1="10.25" x2="12" y2="17.75"/></g>',
  code:   '<g stroke="#fff" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" fill="none"><path d="M10.75 12L8.75 14l2 2"/><path d="M13.25 12l2 2-2 2"/></g>',
  archive:'<g stroke="#fff" stroke-width="1.4" stroke-linecap="round" fill="none" opacity=".92"><line x1="8" y1="10.75" x2="16" y2="10.75"/><line x1="8" y1="17.25" x2="16" y2="17.25"/><line x1="12" y1="13" x2="12" y2="15"/></g>',
};

// Full-frame kinds (image/video/audio/deck/bin) draw bold FILLED art on the
// outer box:
const STANDALONE = {
  img: '<rect x="3" y="3" width="18" height="18" rx="2.5" fill="currentColor" stroke="none"/><path fill="#fff" d="M8.5 10.75A1.75 1.75 0 1 0 8.5 7.25a1.75 1.75 0 0 0 0 3.5zM20 16.5l-4.5-4.5L6 21h12a2 2 0 0 0 2-2z" fill-opacity=".92"/>',
  video: '<rect x="2.5" y="5" width="14" height="14" rx="2" fill="currentColor" stroke="none"/><path fill="currentColor" d="M15.5 10.25L21.5 6.75v10.5l-6-3.5z"/><path fill="#fff" d="M7 9.5l5 2.75L7 15z"/>',
  audio: '<path d="M9 18.5a2.5 2.5 0 1 1 0-5 2.5 2.5 0 0 1 0 5z" fill="currentColor" stroke="none"/><path d="M20 16a2.5 2.5 0 1 1 0-5 2.5 2.5 0 0 1 0 5z" fill="currentColor" stroke="none"/><path stroke="currentColor" stroke-width="2" stroke-linecap="round" fill="none" d="M9 16V6.5l11-2V14"/><path d="M17.5 12.5h4v2h-4z" fill="currentColor" stroke="none"/>',
  deck: '<rect x="2.5" y="3.5" width="19" height="13.5" rx="2" fill="currentColor" stroke="none"/><path fill="#fff" d="M7 13.5l3.5-3.5 3 2 4.5-4.5V13z" fill-opacity=".22"/><g stroke="#fff" stroke-width="1.6" stroke-linecap="round" fill="none"><path d="M7 13.5l3.5-3.5 3 2 4.5-4.5"/></g><g stroke="currentColor" stroke-width="2" stroke-linecap="round" fill="none"><path d="M12 17v3"/><path d="M8 20.5h8"/></g>',
  bin: '<path d="M12 2.5l8 4.6v9.8l-8 4.6-8-4.6V7.1z" fill="currentColor" stroke="none"/><path stroke="#fff" stroke-width="1.5" fill="none" d="M4.5 7L12 11.3L19.5 7"/><path stroke="#fff" stroke-width="1.5" fill="none" d="M12 21V11.3"/>',
};

// ─── render: ink + glyphs into one 24×24 viewBox ───
function iconSvgOf(name) {
  const k = kindOf(name);
  if (STANDALONE[k]) return STANDALONE[k];
  return PAGE_FILL + (KIND_ART[k] ||
    '<g stroke="#fff" stroke-width="1.5" stroke-linecap="round" fill="none" opacity=".9"><line x1="8.5" y1="12.5" x2="15.5" y2="12.5"/><line x1="8.5" y1="16" x2="12.5" y2="16"/></g>');
}


// White-on-accent detail art for chip badges (inner marks only). Kept here so
// chips, the panel and the preview stay one system.
function chipArtOf(name) {
  const k = kindOf(name);
  // standalone kinds: their full-frame art IS the chip glyph (already color-
  // bearing drawings); the chip's ::before accent page is suppressed via css
  // ([data-kind=img] etc.Styles below use .no-badge).
  if (STANDALONE_ART_CHIPS[k]) return STANDALONE_ART_CHIPS[k];
  return KIND_ART[k] || '<g stroke="#fff" stroke-width="1.5" stroke-linecap="round" fill="none" opacity=".9"><line x1="8.5" y1="12.5" x2="15.5" y2="12.5"/><line x1="8.5" y1="16" x2="12.5" y2="16"/></g>';
}
// full-frame marks for img/video/audio/deck/bin chips (badge replaces page)
const STANDALONE_ART_CHIPS = {
  img:    '<g fill="#fff"><circle cx="10" cy="10.4" r="1.9"/><path d="M6 17.5l3.4-3.4 2.4 2.4 3.2-3.2 3 3.2z"/></g>',
  video:  '<g fill="#fff"><path d="M9 9.5l5.5 2.75L9 15z"/></g>',
  audio:  '<g stroke="#fff" stroke-width="1.6" stroke-linecap="round" fill="none"><circle cx="9.5" cy="15" r="1.6"/><circle cx="14.5" cy="13.6" r="1.6"/><path d="M11.1 15V8.5l5-1v4"/></g>',
  deck:   '<g stroke="#fff" stroke-width="1.5" stroke-linecap="round" fill="none"><path d="M8 9.5l3-2.5 2.5 2 3-3"/><rect x="8" y="13.5" width="8" height="3.4" rx="0.8"/></g>',
  bin:    '<g stroke="#fff" stroke-width="1.5" fill="none"><path d="M10 9.75l2 1.15 2-1.15"/><path d="M12 16v-5"/></g>',
};

export { ext, iconSvgOf, iconColorOf, kindOf, ICON_COLOR, TINT_HEX, chipArtOf };
