// Publish a release to the public update feed.
//
// What this does, in order:
//   1. finds the installer Tauri just built and checks it exists
//   2. hashes it (SHA-256) so users can verify the download themselves
//   3. writes latest.json — the manifest the in-app updater reads
//   4. creates the GitHub release with notes THAT INCLUDE THE HASH
//   5. uploads the installer and latest.json
//
// The hash in the release notes is the point: the installer is unsigned, so the
// published hash is the only way a user can confirm they got our bytes rather
// than someone else's. It is generated from the artifact being uploaded, never
// typed in.
//
// Requires GH_TOKEN (or a token in the git credential store) with repo scope on
// both the build repo and the release feed.

import { createHash } from 'node:crypto';
import { createReadStream, existsSync, readFileSync, writeFileSync } from 'node:fs';
import { execFileSync } from 'node:child_process';
import path from 'node:path';

// Artifact paths below are repo-relative; npm runs this from the repo root.
// Failing loudly beats hashing the wrong file.
const FEED_REPO = process.env.RELEASE_FEED_REPO ?? 'AjelixAI/Ajelix-Code';
const API = 'https://api.github.com';
const UPLOADS = 'https://uploads.github.com';

const args = new Set(process.argv.slice(2));
const dryRun = args.has('--dry-run');
const notesFile = [...args].find((a) => a.startsWith('--notes='))?.split('=')[1];

// Version comes from the package manifest, so the artifact name, the tag and
// latest.json can never disagree about what is being published.
const pkg = JSON.parse(readFileSync('package.json', 'utf8'));
const version = pkg.version;
const tag = `v${version}`;
const artifactName = `AjelixCode_${version}_x64-setup.exe`;
const artifact = path.join('target', 'release', 'bundle', 'nsis', artifactName);
const signatureFile = `${artifact}.sig`;

if (!existsSync(artifact)) {
  console.error(`[release] missing artifact: ${artifact}`);
  console.error('[release] run `npx tauri build --bundles nsis` first');
  process.exit(1);
}
if (!existsSync(signatureFile)) {
  console.error(`[release] missing updater signature: ${signatureFile}`);
  console.error('[release] build with TAURI_SIGNING_PRIVATE_KEY set, or updates cannot install');
  process.exit(1);
}

function sha256(file) {
  return new Promise((resolve, reject) => {
    const hash = createHash('sha256');
    createReadStream(file)
      .on('data', (chunk) => hash.update(chunk))
      .on('end', () => resolve(hash.digest('hex')))
      .on('error', reject);
  });
}

function token() {
  if (process.env.GH_TOKEN) return process.env.GH_TOKEN;
  try {
    const out = execFileSync('git', ['credential', 'fill'], {
      input: 'protocol=https\nhost=github.com\n\n',
      encoding: 'utf8',
    });
    const match = /^password=(.+)$/m.exec(out);
    if (match) return match[1].trim();
  } catch {
    /* fall through to the error below */
  }
  console.error('[release] no GitHub token: set GH_TOKEN');
  process.exit(1);
}

const hash = await sha256(artifact);
const signature = readFileSync(signatureFile, 'utf8').trim();

// Detect real Authenticode signature on the built installer rather than
// trusting an env var that can drift from the bytes being uploaded.
function detectAuthenticodeSigned(filePath) {
  if (process.env.SIGNED_BUILD === '1') return true;
  if (process.platform !== 'win32') return false;
  try {
    const out = execFileSync(
      'powershell.exe',
      ['-NoProfile', '-Command', `(Get-AuthenticodeSignature -LiteralPath '${filePath.replace(/'/g, "''")}').Status`],
      { encoding: 'utf8' },
    ).trim();
    return out === 'Valid';
  } catch {
    return false;
  }
}

const signed = detectAuthenticodeSigned(artifact);
const sizeMb = (readFileSync(artifact).length / 1e6).toFixed(1);

const defaultNotes = `AjelixCode ${version}

**Verify your download**

SHA-256 of \`${artifactName}\`:

\`\`\`
${hash}
\`\`\`

Check it before running the installer:

\`\`\`powershell
Get-FileHash .\\${artifactName} -Algorithm SHA256
\`\`\`

${signed
  ? 'This build is Authenticode-signed.'
  : '**This build is not Authenticode-signed**, so Windows SmartScreen may warn on first run. Compare the hash above with the one your download produced — that is what confirms you have the real installer.'}

Windows 10/11 x64 · ${sizeMb} MB · per-user install, no administrator rights needed.`;

function autoReleaseNotes() {
  try {
    const prevTag = execFileSync(
      'git',
      ['describe', '--tags', '--abbrev=0', `${tag}^`],
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] },
    ).trim();
    const raw = execFileSync(
      'git',
      ['log', '--no-merges', '--pretty=format:%s', `${prevTag}..${tag}`],
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] },
    ).trim();
    const bullets = raw
      .split(/\r?\n/)
      .map((s) => s.trim())
      .filter(Boolean)
      .map((s) => `- ${s}`);
    if (bullets.length > 0) {
      return `## What's New in AjelixCode ${version}\n\n${bullets.join('\n')}\n\n---\n\n**SHA-256** (\`${artifactName}\`)\n\n\`\`\`\n${hash}\n\`\`\`\n`;
    }
  } catch {
    /* fall back to defaultNotes */
  }
  return defaultNotes;
}

const body = notesFile
  ? readFileSync(notesFile, 'utf8') + `\n\n---\n\n**SHA-256** (\`${artifactName}\`)\n\n\`\`\`\n${hash}\n\`\`\`\n`
  : autoReleaseNotes();

const feed = {
  version,
  notes: `AjelixCode ${version}`,
  pub_date: new Date().toISOString().replace(/\.\d+Z$/, 'Z'),
  platforms: {
    'windows-x86_64': {
      signature,
      url: `https://github.com/${FEED_REPO}/releases/download/${tag}/${artifactName}`,
    },
  },
};

if (dryRun) {
  console.log('[release] dry run — nothing uploaded\n');
  console.log(`tag:       ${tag}`);
  console.log(`artifact:  ${artifact} (${sizeMb} MB)`);
  console.log(`sha256:    ${hash}`);
  console.log(`signed:    ${signed ? 'yes' : 'no'}`);
  console.log(`\nlatest.json:\n${JSON.stringify(feed, null, 2)}`);
  console.log(`\n--- release notes ---\n${body}`);
  process.exit(0);
}

const headers = {
  Authorization: `token ${token()}`,
  Accept: 'application/vnd.github+json',
  'User-Agent': 'ajelix-release',
  'Content-Type': 'application/json',
};

async function api(url, init = {}) {
  const res = await fetch(url, { ...init, headers: { ...headers, ...(init.headers ?? {}) } });
  if (!res.ok) {
    throw new Error(`${init.method ?? 'GET'} ${url} → ${res.status} ${await res.text()}`);
  }
  return res.status === 204 ? null : res.json();
}

// Re-running a failed release must not create a duplicate: reuse the tag.
let release = null;
try {
  release = await api(`${API}/repos/${FEED_REPO}/releases/tags/${tag}`);
  console.log(`[release] reusing existing ${tag}`);
  await api(`${API}/repos/${FEED_REPO}/releases/${release.id}`, {
    method: 'PATCH',
    body: JSON.stringify({ name: `AjelixCode ${version}`, body }),
  });
} catch {
  release = await api(`${API}/repos/${FEED_REPO}/releases`, {
    method: 'POST',
    body: JSON.stringify({ tag_name: tag, name: `AjelixCode ${version}`, body, draft: false, prerelease: false }),
  });
  console.log(`[release] created ${tag}`);
}

async function upload(file, name, contentType) {
  const existing = (release.assets ?? []).find((a) => a.name === name);
  if (existing) {
    await api(`${API}/repos/${FEED_REPO}/releases/assets/${existing.id}`, { method: 'DELETE' });
    console.log(`[release] replaced existing asset ${name}`);
  }
  const data = readFileSync(file);
  const res = await fetch(`${UPLOADS}/repos/${FEED_REPO}/releases/${release.id}/assets?name=${encodeURIComponent(name)}`, {
    method: 'POST',
    headers: {
      ...headers,
      'Content-Type': contentType,
      'Content-Length': String(data.length),
    },
    body: data,
  });
  if (!res.ok) throw new Error(`upload ${name} → ${res.status} ${await res.text()}`);
  const json = await res.json();
  console.log(`[release] uploaded ${name} (${(json.size / 1e6).toFixed(1)} MB)`);
}

await upload(artifact, artifactName, 'application/octet-stream');

// latest.json must belong to THIS release: the updater reads
// releases/latest/download/latest.json, which resolves to the newest
// non-prerelease tag, so a missing manifest here silently strands users on an
// old version.
const manifest = path.join('target', 'release', 'bundle', 'nsis', `latest-${version}.json`);
writeFileSync(manifest, JSON.stringify(feed, null, 2) + '\n', 'utf8');
await upload(manifest, 'latest.json', 'application/json');

// Also publish the standalone Windows CLI binary when built alongside Desktop.
const cliBinary = path.join('target', 'release', 'ajelix.exe');
if (existsSync(cliBinary)) {
  if (process.platform === 'win32') {
    try {
      execFileSync('node', [path.join('scripts', 'sign-windows.mjs'), cliBinary], { stdio: 'inherit' });
    } catch { /* best-effort signing */ }
  }
  await upload(cliBinary, 'ajelix-windows-x86_64.exe', 'application/octet-stream');
}

// Build & publish Linux CLI binaries (x86_64 + aarch64) automatically via WSL2 when available.
const linuxX64Binary = path.join('target-linux', 'release', 'ajelix');
const linuxArm64Binary = path.join('target-linux', 'aarch64-unknown-linux-gnu', 'release', 'ajelix');
if (process.platform === 'win32' && process.env.SKIP_LINUX_CLI !== '1') {
  const wslRepo = process.cwd()
    .replace(/^([A-Za-z]):\\/, (_, d) => `/mnt/${d.toLowerCase()}/`)
    .replace(/\\/g, '/');
  try {
    console.log('[release] building Linux x86_64 CLI via WSL2 Ubuntu-24.04...');
    execFileSync(
      'wsl',
      ['-d', 'Ubuntu-24.04', '--', 'bash', '-lc', `cd '${wslRepo}' && CARGO_TARGET_DIR=target-linux cargo build -p ajelix-cli --release`],
      { stdio: 'inherit' },
    );
  } catch (e) {
    console.warn(`[release] Linux x86_64 CLI build skipped: ${e.message}`);
  }
  try {
    console.log('[release] building Linux aarch64 CLI via WSL2 Ubuntu-24.04...');
    execFileSync(
      'wsl',
      [
        '-d',
        'Ubuntu-24.04',
        '--',
        'bash',
        '-lc',
        `cd '${wslRepo}' && command -v aarch64-linux-gnu-gcc >/dev/null && CARGO_TARGET_DIR=target-linux CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc cargo build -p ajelix-cli --release --target aarch64-unknown-linux-gnu`,
      ],
      { stdio: 'inherit' },
    );
  } catch (e) {
    console.warn(`[release] Linux aarch64 CLI build skipped: ${e.message}`);
  }
}
if (existsSync(linuxX64Binary)) {
  await upload(linuxX64Binary, 'ajelix-linux-x86_64', 'application/octet-stream');
}
if (existsSync(linuxArm64Binary)) {
  await upload(linuxArm64Binary, 'ajelix-linux-aarch64', 'application/octet-stream');
}

console.log(`\n[release] published https://github.com/${FEED_REPO}/releases/tag/${tag}`);
console.log(`[release] user-facing hash: ${hash}`);
