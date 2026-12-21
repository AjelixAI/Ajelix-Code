// Windows code signing, best-effort.
//
// Called by Tauri as `signCommand` with the installer path. It is deliberately
// FAIL-OPEN: if signing is not configured, or the timestamp server is down, or
// the certificate profile is wrong, this exits 0 and the build produces an
// unsigned installer. A signing outage must never stop a release — the update
// feed's own signature (minisign, verified in-app) is what protects updates,
// and the installer hash published per release covers the download.
//
// Verified ordering: Tauri runs this BEFORE it takes the updater signature, so
// the .sig covers the signed bytes. Signing cannot invalidate an update.
//
// Modes, chosen by which environment variables are present:
//
//   AZURE_TRUSTED_SIGNING_*  -> Azure Trusted Signing via signtool's dlib
//   WINDOWS_CERT_FILE        -> a .pfx on disk (OV/EV with an imported cert)
//   neither                  -> skipped, exit 0, says so once
//
// Exit codes: 0 always, unless invoked with --strict (used by the release
// script to assert that a signing attempt actually happened).

import { existsSync, readdirSync } from 'node:fs';
import { spawnSync } from 'node:child_process';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

// Tauri invokes signCommand with cwd=src-tauri, while `npm run` uses the repo
// root. Anchor on this file instead of cwd so both work.
const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const SRC_TAURI = path.join(REPO_ROOT, 'src-tauri');

const strict = process.argv.includes('--strict');
const target = process.argv.slice(2).find((a) => !a.startsWith('--'));

function skip(reason) {
  // Unsigned is a supported, normal outcome — not a failure.
  console.error(`[sign] skipped: ${reason}`);
  process.exit(strict ? 1 : 0);
}

function fail(reason) {
  // Under --strict a broken signer is a build failure: the caller asked for a
  // signed build and silently shipping unsigned would be a lie.
  console.error(`[sign] FAILED: ${reason}`);
  process.exit(strict ? 1 : 0);
}

if (!target) skip('no file supplied');
if (!existsSync(target)) fail(`file not found: ${target}`);

// signtool ships with the Windows SDK. Find it rather than assuming it is on
// PATH: on a clean CI image it usually is not.
function findSigntool() {
  if (process.env.SIGNTOOL_PATH) return process.env.SIGNTOOL_PATH;
  const roots = [
    process.env['ProgramFiles(x86)'],
    process.env.ProgramFiles,
    'C:\\Program Files (x86)',
  ].filter(Boolean);
  for (const root of roots) {
    const kits = path.join(root, 'Windows Kits', '10', 'bin');
    if (!existsSync(kits)) continue;
    // Newest SDK first; the bin layout is <root>/<version>/<arch>/signtool.exe.
    const versions = readdirSync(kits)
      .filter((v) => /^\d+\./.test(v))
      .sort()
      .reverse();
    for (const version of versions) {
      const exe = path.join(kits, version, 'x64', 'signtool.exe');
      if (existsSync(exe)) return exe;
    }
  }
  return null;
}

const signtool = findSigntool();

function run(args, label) {
  const result = spawnSync(signtool, args, { stdio: 'inherit' });
  if (result.error) return fail(`${label}: ${result.error.message}`);
  if (result.status !== 0) return fail(`${label}: signtool exited ${result.status}`);
  console.error(`[sign] ${label}: signed ${path.basename(target)}`);
}

function signWithTrustedSigning() {
  const metadata = path.join(SRC_TAURI, 'trusted-signing-metadata.json');
  const dlib = path.join(SRC_TAURI, 'Azure.CodeSigning.Dlib.dll');
  if (!existsSync(metadata) || !existsSync(dlib)) return false;

  const hasServicePrincipal = Boolean(
    process.env.AZURE_TENANT_ID
    && process.env.AZURE_CLIENT_ID
    && process.env.AZURE_CLIENT_SECRET,
  );
  const hasExplicitFlags = Boolean(
    process.env.AZURE_TRUSTED_SIGNING_ENDPOINT
    && process.env.AZURE_TRUSTED_SIGNING_ACCOUNT
    && process.env.AZURE_TRUSTED_SIGNING_PROFILE,
  );
  const useCliAuth = process.env.AZURE_TRUSTED_SIGNING_USE_CLI === '1';

  if (!hasServicePrincipal && !hasExplicitFlags && !useCliAuth) return false;

  run(
    [
      'sign', '/v', '/debug',
      '/fd', 'SHA256',
      '/tr', process.env.AZURE_TRUSTED_SIGNING_TIMESTAMP ?? 'http://timestamp.acs.microsoft.com',
      '/td', 'SHA256',
      '/dlib', dlib,
      '/dmdf', metadata,
      target,
    ],
    'trusted-signing',
  );
  return true;
}

function signWithPfx() {
  const file = process.env.WINDOWS_CERT_FILE;
  if (!file) return false;
  const password = process.env.WINDOWS_CERT_PASSWORD ?? '';
  const args = ['sign', '/v', '/fd', 'SHA256', '/f', file];
  if (password) args.push('/p', password);
  args.push('/tr', process.env.WINDOWS_TIMESTAMP ?? 'http://timestamp.digicert.com', '/td', 'SHA256', target);
  run(args, 'pfx');
  return true;
}

if (!signtool) skip('signtool.exe not found (install the Windows SDK, or set SIGNTOOL_PATH)');
if (signWithTrustedSigning()) process.exit(0);
if (signWithPfx()) process.exit(0);
skip('no signing credentials configured (AZURE_TRUSTED_SIGNING_* or WINDOWS_CERT_FILE)');
