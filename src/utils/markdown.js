// utils/markdown.js — the ARTIFACT STORE only.
import { reactive } from 'vue';
//
// The old markdown rendering pipeline (DOMPurify + math placeholders
// + chipify) is RETIRED: message bodies render through vue-stream-markdown
// (Comark stateful parser, StreamingMarkdown.vue). This module keeps only
// the shared artifact store the chat store + ArtifactChip read from:
//   - complete fenced code blocks ≥ ARTIFACT_THRESHOLD lines hoist to a chip
//     (content cached under a stable content hash)
//   - streaming partial blocks mutate ONE live entry ('live-…' key) per
//     chunk — zero store churn while the block grows
//   - hashes are byte-compatible with the pre-library pipeline (artHash
//     unchanged), so chips clicked mid-stream and the same chip after
//     settle resolve to the same store entry.
import { langLabel, formatBytes } from './format.js';
import { kindOf, TINT_HEX } from './fileIcon.js';


// Only genuinely VIEWABLE blocks hoist to a chip. A code block the user reads
// (python, js, css…) stays an ordinary code block in the message — hoisting it
// turned every snippet into a "save to workspace" chip, which is not how an
// artifact works: artifacts are real files/web apps, code blocks are code.
// These are the types whose whole point is to be rendered.
const HOISTABLE = new Set(['html', 'svg', 'mermaid']);
export const ARTIFACT_THRESHOLD = 5;

// REACTIVE Map (Vue 3.5 deep collection reactivity): ArtifactChip's
// computeds read entries across components; the streaming hoist mutates ONE
// live entry's code per chunk — a plain Map is invisible to Vue, so the chip
// froze its line count until remount. With reactive() every mutation
// re-runs exactly the chips reading that entry.
const artifactStore = reactive(new Map());   // hash -> { code, lang, title, streaming? }

export function artHash(code, lang, title) {
  // djb2 xor — stable, fast, 48-bit readable
  let h = 5381;
  const str = code + '\x00' + lang + '\x00' + (title || '');
  for (let i = 0; i < str.length; i++) h = ((h << 5) + h + str.charCodeAt(i)) & 0xFFFFFFFFFFFF;
  const hex = (h & 0xFFFFFFFFFFFF).toString(16).padStart(12, '0');
  return hex + '-' + str.length.toString(36);
}

export function artifactOf(hash) { return artifactStore.get(hash) || null; }

export function artifactStoreFromModule() { return artifactStore; }

export function artifactMetaOf(a) {
  const lang = a.lang, title = a.title;
  const lines = a.code ? a.code.split('\n').length : 0;
  const displayName = title || langLabel(lang);
  const kb = formatBytes(a.code.length);
  return { displayName, meta: langLabel(lang) + ' · ' + lines + ' lines · ' + kb, lines };
}



// ── THE display seam ───────────────────────────────────────────────────────
// Model text → user text. EVERY markdown surface renders through this.
//
// It exists because the transform chain was copy-pasted per renderer, and a
// surface that forgot one step leaked sandbox internals straight into the UI:
// the file-preview pane called none of them, and a backticked `/mnt/workspace/…`
// slipped past wrapWorkspacePaths anyway. Redaction is a
// property of the BOUNDARY, not a step each caller must remember.
//
// Order matters:
//   demoteLatexFences      fenced ```latex → $$ so KaTeX claims it
//   defuseFilenameAutolinks bare "x.md" → `x.md` ('.md' is a real TLD)
//   wrapWorkspacePaths     paths → <file-pill> / clean names
//   hoistArtifacts         large html/svg/mermaid fences → artifact chips
const FOR_DISPLAY_CACHE_MAX = 256;
const forDisplayCache = new Map();

function hasUnclosedFence(raw) {
  if (!raw.includes('```')) return false;
  let count = 0;
  const re = /(?:^|\n) {0,3}```/g;
  while (re.exec(raw) !== null) count++;
  return (count & 1) === 1;
}

export function forDisplay(raw) {
  const input = raw || '';
  if (!input) return { text: '', keys: [] };
  // Cache settled markdown outputs (balanced fences, <= 64 KiB) so switching
  // chats, expanding history windows, and scrolling never re-run the regex
  // transform pipeline. Unclosed live fences still run fresh so live artifact
  // chips update smoothly.
  const cacheable = input.length <= 65536 && !hasUnclosedFence(input);
  if (cacheable) {
    const hit = forDisplayCache.get(input);
    if (hit !== undefined) {
      forDisplayCache.delete(input);
      forDisplayCache.set(input, hit);
      return hit;
    }
  }
  const out = hoistArtifacts(wrapWorkspacePaths(defuseFilenameAutolinks(demoteLatexFences(input)), true));
  if (cacheable) {
    if (forDisplayCache.size >= FOR_DISPLAY_CACHE_MAX) {
      forDisplayCache.delete(forDisplayCache.keys().next().value);
    }
    forDisplayCache.set(input, out);
  }
  return out;
}

// Fenced ```latex blocks: models often emit math this way, but a code fence
// renders as CODE — the user wants the math. Rewrite to $$ delimiters before
// parsing so KaTeX picks it up.
export function demoteLatexFences(raw) {
  if (!raw || !raw.includes('```')) return raw;
  return raw.replace(/(^|\n) {0,3}```\s*(latex|tex|math)\b[^\n]*\n([\s\S]*?)\n {0,3}```(?=\n|$)/gi,
    (_, pre, _lang, body) => pre + "$$\n" + body + "\n$$");
}

// ── text-level transforms applied BEFORE the parser (StreamingMarkdown) ──

// GFM autolink-literal defusal: the parser turns bare prose filenames like
// PLAYBOOK.md into https://playbook.md/ ('.md' is Moldova's TLD) — a
// phantom external link the confirm popup then offers to visit. Defuse by
// wrapping the bare filename in backticks ONLY when it is (a) not already
// inside code/backticks/links (the split below reuses wrapWorkspacePaths'
// protected-segment grammar) and (b) directly followed by sentence
// punctuation/space/end — i.e. plain prose mention, not a URL fragment or
// an existing link target. Result: renders as code-styled text (correct
// meaning: it IS a filename), unclickable, no popup.
const FILENAME_DOT_TLD = /(^|[\s>([@~])([A-Za-z0-9][A-Za-z0-9._-]*\.(?:md|pdf|docx?|xlsx?|pptx?|csv|json|yaml|yml|py|js|ts|sh|html?|zip))(?=[\s.,;:!?)\]]|$)/gm;
// WELL-KNOWN LIBRARY/PRODUCT NAMES: capitalized ".js" names that are
// PRODUCTS, not workspace files (Chart.js, ECharts.js, Vue.js...). The
// filename autolink defuser must NOT claim them — "built with Chart.js"
// is a product mention, never a file the run created. A real workspace
// file with one of these exact names is rare; losing its pill is the
// right trade against pillifying every library mention.
const LIBRARY_DOT_JS = /^(Chart|Echarts?|Mermaid|Apexcharts|Plotly|Vue|React|D3|Three|Day|Luxon|Moment|Swiper|GSAP|Lodash|Axios|Leaflet|Mathjax|KaTeX|Alpine|Htmx|Sortable|Flatpickr|Quill|Plyr|Hls)\.js$/i;
export function defuseFilenameAutolinks(raw) {
  if (!raw) return raw;
  return raw.split(/([[^\]]*\]\([^)]*\)|`[^`]*`|"[^"]*")/).map(seg =>
    /^([[^\]]*\]\(|`|")/.test(seg) ? seg
      : seg.replace(FILENAME_DOT_TLD, (_, pre, name) =>
          LIBRARY_DOT_JS.test(name) ? pre + name   // product name, leave bare
          : pre + '`' + name + '`')
  ).join('');
}


// Workspace path → file-pill custom tag. The library maps <file-pill> to
// FilePill.vue (components mapping) — normal markdown links are untouched
// (the old pipeline rewrote ALL anchors; the tag path only claims our own
// emitted tags). kindOf/TINT_HEX drive the icon + accent, same as before.
//
// THREE mention shapes claim the pill treatment (anything the model writes
// that names a workspace file becomes clickable — never raw path text):
//   1. /mnt/… absolute paths (sandbox + image tool result shape)
//   2. workspace-relative paths ("images/logo.png", "data/results.csv")
//   3. bare filenames already defused into code spans ("logo.png") —
//      defuseFilenameAutolinks backticked them to kill the phantom-link
//      autolink; we upgrade those spans to pills because they ARE files
//      the run touched. Code spans whose content isn't a plausible
//      workspace filename (commands, flags, code snippets) stay code.
// A real-file check is impossible client-side; the pill opens the preview
// dock, which shows its own not-found state for a miss.
// Combined matcher: absolute /mnt/… OR workspace-relative, one pass.
// Absolute first so the relative branch never claims its tail.
const KNOWN_EXT = '(?:png|jpe?g|gif|webp|svg|pdf|csv|tsv|xlsx?|xlsm|docx?|pptx?|ppt|odt|ods|odp|json|xml|ya?ml|toml|md|txt|html?|css|scss|sass|less|js|jsx|ts|tsx|mjs|cjs|vue|svelte|py|ipynb|rs|go|cs|csproj|sln|c|cc|cpp|cxx|h|hh|hpp|hxx|cu|cuh|java|kt|kts|swift|rb|php|sql|sh|bash|zsh|ps1|bat|cmd|graphql|gql|proto|tf|hcl|zig|lua|dart|ex|exs|scala|gradle|cmake|ini|cfg|conf|zip)';
// Workspace-relative body: dir-prefixed filename with a known extension.
// The combined pass below alternates it with absolute /mnt/… paths.
//
// SPACES are excluded here on purpose. In PROSE a space is the only delimiter,
// so allowing one would let the matcher swallow ordinary words ("see the file
// My Folder/x.md" would claim "the file My Folder/x.md"). Delimited contexts —
// markdown link targets and backticks — use WS_REL_BODY_SP below, where the
// closing delimiter removes that ambiguity.
const WS_REL_BODY = "(?:[\\w@.-]+\\/)*[\\w@-]+(?:\\([^)]*\\))?[\\w@.-]*\\." + KNOWN_EXT;
// Same shape but space-tolerant, for DELIMITED contexts only. A folder with a
// space ("My Folder/notes.md") is a real path the model writes constantly; the
// old no-space body split it, so a markdown link [notes.md](My Folder/notes.md)
// pill'd the LABEL while leaving the target an anchor — clicking it raised
// "Open external link?" for a local file.
const WS_REL_BODY_SP = "(?:[\\w@.-][\\w@. -]*\\/)*[\\w@-][\\w@ -]*\\." + KNOWN_EXT;
// Single-pass combined matcher (absolute | relative). Chained replaces let
// the second re-match the %-escapes inside the first's emitted pill markup
// (nested-pill corruption, probe: /mnt/workspace/Q3%sales.csv) — an
// alternation never rescans replaced output. The trailing-context check
// delimits both branches; the ':'-preceded guard (call site) keeps URL tails.
// ABSOLUTE paths in prose may contain spaces ("/mnt/workspace/My Folder/x.md")
// — the old [^\s…]+ branch split that into two pills ("…/My" + "Folder/x.md").
// Where such a path ENDS in prose is the only ambiguity, and a known extension
// followed by a delimiter settles it. Extensionless absolute paths keep the
// no-space branch (they cannot be delimited any other way).
const WS_ABS_PROSE_SP = "\\/mnt\\/(?!\\/)(?:[^\\s)\\]\"']|\\s(?=[\\w@.-]))*?\\.(?:" + KNOWN_EXT + ")(?=$|[\\s.,;:!?)\\]\"'])";
const WS_ABS_PROSE = "\\/mnt\\/[^\\s)\\]\"']+";
const WS_ANY_PATH_RE = new RegExp(
  "(" + WS_ABS_PROSE_SP + "|" + WS_ABS_PROSE + "|(?<![\\w/.\\\\-])" + WS_REL_BODY + ")(?=$|[\\s.,;:!?)\\]\"'])",
  "g");
// A backticked span is a workspace file when it is a bare filename (or a
// dir/name.png-style relative path) with a known extension.
const BT_FILE_RE = new RegExp("^(" + WS_REL_BODY_SP + ")$");
// A backticked ABSOLUTE /mnt/… path. Extension-agnostic for the same reason
// WS_ABS_TARGET_RE is (below): /mnt/… is unambiguous by construction — it can
// only be a sandbox path. The anchored file pattern above rejects it (it has
// no leading slash), and the backtick early-return meant the prose pass never
// saw it either, so `` `/mnt/workspace/app/manifest.json` `` rendered as raw
// path text in the user's message.
const BT_ABS_PATH_RE = /^\/mnt\/(?!\/)[^`]*$/;
// A backticked DIRECTORY (trailing slash, or an /mnt/… path with no file
// extension). Not pillable — a directory has nothing to preview — but it must
// still stop showing the sandbox prefix.
const BT_DIR_RE = /^\/mnt\/(?!\/)[^`]*\/$/;
// A markdown-link TARGET is a workspace file when it is an absolute /mnt/…
// path or a bare workspace-relative path — no scheme, no host: scheme-relative
// //host/… and absolute URLs stay links.
//
// The absolute branch does NOT require a known extension. It used to, because
// the relative branch needs one to avoid claiming ordinary prose — but an
// /mnt/… path is unambiguous by construction: it can only be a sandbox file.
// Requiring an extension meant a model link to /mnt/workspace/data.bin (or
// .dat, .log, extensionless) fell through as a REAL anchor, so clicking it
// raised "Open external link?" for a file that never leaves the sandbox.
const WS_ABS_TARGET_RE = /^\/mnt\/(?!\/)[^)\]"']*(?:\([^)]*\)[^)\]"']*)*$/;
const WS_TARGET_RE = new RegExp(
  "^(?:\\/mnt\\/(?!\\/)[^)\\]\"']*(?:\\([^)]*\\)[^)\\]\"']*)*|(?:" + WS_REL_BODY_SP + "))$");
// Percent-decode that cannot throw: a bare '%' (non-hex escape) in a
// workspace path is ordinary model output ("Q3%sales.csv"), and an
// unguarded decodeURIComponent blanks the ENTIRE message row (the throw
// aborts StreamingMarkdown's transform). Fall back to the raw string.
function safeDecode(p) {
  try { return decodeURIComponent(p); } catch { return p; }
}
// HTML-escape pill labels: the decoded basename can contain <>& (via
// %3C-style escapes in a matched path); unescaped, that markup flows into
// the Comark parse. Containment today relies on the downstream security
// plugin — the emitter must guarantee text stays text.
function escapeLabel(s) {
  return String(s).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');
}
export function wrapWorkspacePaths(raw, forUser = false) {
  const fname = (p) => safeDecode(p).replace(/\\/g, '/').replace('/mnt/workspace/', '').replace('/mnt/', '');
  // Trailing slashes are stripped BEFORE splitting: `a/b/` split on '/' ends
  // in an empty segment, so base() returned '' and a directory mention
  // rendered as a pill with no text at all.
  const base = (p) => fname(p).replace(/\/+$/, '').split('/').pop() || fname(p).replace(/\/+$/, '');
  // A DIRECTORY is a path the model wrote with a TRAILING SLASH — nothing
  // else. An extensionless /mnt/… path is a real file the pill must claim
  // (pinned by "pills /mnt paths with no extension at all"), so extension
  // absence can never mean "directory". A directory is not previewable, so a
  // pill would open a not-found; show the clean relative name instead. Either
  // way the sandbox prefix never reaches the user.
  const isDir = (p) => /\/$/.test(p);
  const cleanDir = (p) => '`' + escapeLabel(fname(p).replace(/\/+$/, '')) + '/`';
  // Display surfaces keep the sandbox prefix out of pill attributes as well
  // as labels. Direct wrapWorkspacePaths callers retain the original target.
  const displayPath = (p) => p.replace(/^\/mnt\/workspace\//, '').replace(/^\/mnt\//, '');
  const pill = (p, label) => {
    if (isDir(p)) return cleanDir(p);
    const kind = kindOf(base(p));
    // NOTE: direct transform callers keep the raw path attribute (quotes are
    // excluded from every match charset, so no attr breakout is possible;
    // FilePill decodes it itself). Only the LABEL is escaped — escaping the
    // attr would let WS_REL_PATH_RE re-match the %xx escapes it introduces
    // and nest pills inside the tag (verified by probe).
    return `<file-pill path="${forUser ? displayPath(p) : p}" kind="${kind}" accent="${TINT_HEX[kind] || TINT_HEX.file}">${escapeLabel(label)}</file-pill>`;
  };
  return raw.split(/(\[[^\]]*\]\([^()]*(?:\([^)]*\)[^()]*)*\)|`[^`]*`|"[^"]*"|https?:\/\/[^\s)\]"'<>]+)/).map(seg => {
    // Backticked bare filename → pill (shape 3). Quotes and BARE URLs stay
    // untouched (a URL can carry a workspace path in its query —
    // https://host/?path=/mnt/workspace/x.csv — and pilling inside it
    // would corrupt the link markup).
    const bt = /^`([^`]*)`$/.exec(seg);
    if (bt) {
      const inner = bt[1];
      // Absolute /mnt/… inside backticks: the anchored file pattern above
      // rejects it (no leading slash) and the early-return below would have
      // left it raw, so `` `/mnt/workspace/app/manifest.json` `` reached the
      // user as sandbox path text. Absolute paths are unambiguous, so the
      // pill claims them whatever the extension.
      if (BT_ABS_PATH_RE.test(inner)) {
        // A directory has nothing to preview: show the clean relative name
        // (prefix stripped) instead of a pill that would open a not-found.
        if (BT_DIR_RE.test(inner)) return cleanDir(inner);
        return pill(inner, base(inner));
      }
      if (BT_FILE_RE.test(inner)) return pill(inner, base(inner));
      // Commands and other non-file code spans stay verbatim, even when the
      // command itself mentions /mnt/.
      return seg;
    }
    if (/^("|https?:\/\/)/.test(seg)) return seg;
    // Markdown LINK segment (shape 4). The model wraps generated files in
    // links ([name.xlsx](/mnt/workspace/…)); left as anchors they render the
    // external-link affordance + the 'Open external link?' confirm for a
    // LOCAL file — nonsense. Only a link whose ENTIRE target is a workspace
    // path claims the pill (the label becomes the pill text); everything
    // else — remote targets, scheme-relative //host/…, URLs with a workspace
    // path only in the query, relative app routes — falls through to the
    // PROSE pass below with the anchor STRUCTURE preserved: the combined
    // matcher's ':'-guard already refuses paths right after a scheme colon,
    // and link targets sit directly after '](' — strip the brackets out of
    // the prose pass by returning untouched when the target region matches.
    const mdLink = /^(\[[^\]]*\]\()([^()]*(?:\([^)]*\)[^()]*)*)\)$/.exec(seg);
    if (mdLink) {
      const target = mdLink[2];
      if (WS_TARGET_RE.test(target)) {
        const label = seg.slice(1, seg.indexOf(']')).replace(/`/g, '').trim();
        return pill(target, label || base(target));
      }
      // Not a workspace file: remote/app-route link — keep it a LINK, but
      // never let the prose pass pill anything INSIDE the target (the
      // '?path=/mnt/workspace/x.csv' query). The label text may still name
      // a workspace file — pill only the LABEL region.
      const labelText = seg.slice(1, seg.indexOf(']'));
      const pilledLabel = labelText.replace(WS_ANY_PATH_RE, (match, p, off, s) => {
        const before = s.slice(Math.max(0, off - 1), off);
        return before === ':' ? match : pill(p, base(p));
      });
      return '[' + pilledLabel + '](' + target + ')';
    }
    // PROSE: ONE combined pass (see WS_ANY_PATH_RE) — no rescanning of
    // replaced output, so pills never nest.
    return seg.replace(WS_ANY_PATH_RE, (match, p, off, s) => {
      // URL tail (after a scheme colon): keep the link intact.
      const before = s.slice(Math.max(0, off - 1), off);
      if (before === ':') return match;
      return pill(p, base(p));
    });
  }).join('');
}
// Hoist artifact-fence pairs into the store, emit <artifact> tags for the
// chip mapping. Mirrors the pre-library contract: stable content hash for
// closed blocks, ONE live entry mutated per chunk for streaming blocks.
export function hoistArtifacts(raw) {
  if (!raw || !raw.includes('```')) return { text: raw, keys: [] };
  const lines = raw.split('\n');
  const out = [];
  const keys = [];
  let i = 0;
  while (i < lines.length) {
    const m = /^ {0,3}```\s*([\w+#.-]*)([^\n]*)$/.exec(lines[i]);
    if (!m || /^ {0,3}```\s*$/.test(lines[i])) { out.push(lines[i]); i++; continue; }
    const lang = (m[1] || '').trim();
    const title = (m[2] || '').trim()
      .replace(/title\s*=\s*/i, '')
      .replace(/^["']+/, '')
      .replace(/["']+$/, '')
      .trim();
    let j = i + 1;
    while (j < lines.length && !/^ {0,3}```\s*$/.test(lines[j])) j++;
    if (j >= lines.length) {
      // Unterminated = still streaming: keep the fence (the parser shows an
      // incomplete code block) + track the live entry for the chip overlay.
      const partial = lines.slice(i + 1).filter(l => l.trim()).join('\n');
      const n = partial ? partial.split('\n').length : 0;
      if (n >= ARTIFACT_THRESHOLD && HOISTABLE.has(lang.toLowerCase())) {
        const liveKey = 'live-' + (title || lang || 'code');
        let live = artifactStore.get(liveKey);
        if (!live || live.seek !== i) {
          artifactStore.set(liveKey, { code: partial, lang: lang || 'text', title, streaming: true, seek: i });
        } else {
          live.code = partial;
        }
        if (!keys.includes(liveKey)) keys.push(liveKey);
        out.push('<artifact hash="' + liveKey.replace(/"/g, '') + '" streaming="1"></artifact>');
      } else {
        out.push(lines.slice(i).join('\n'));
      }
      break;
    }
    const codeText = lines.slice(i + 1, j).join('\n');
    if (j - i - 1 >= ARTIFACT_THRESHOLD && codeText.trim() && HOISTABLE.has(lang.toLowerCase())) {
      const hash = artHash(codeText, lang, title);
      // Set only on NEW or CHANGED content: an unconditional set inserts a
      // fresh object into the reactive Map per SSE event even for blocks
      // that finished streaming long ago, dirtying every settled chip on
      // screen (~40 re-renders/s per block) and re-hashing O(code) per event.
      const prev = artifactStore.get(hash);
      if (!prev || prev.code !== codeText || prev.lang !== (lang || 'text') || prev.title !== title) {
        artifactStore.set(hash, { code: codeText, lang: lang || 'text', title });
      }
      if (!keys.includes(hash)) keys.push(hash);
      out.push('<artifact hash="' + hash.replace(/"/g, '') + '"></artifact>');
      i = j + 1;
      continue;
    }
    out.push(lines.slice(i, j + 1).join('\n'));
    i = j + 1;
  }
  return { text: out.join('\n'), keys };
}
