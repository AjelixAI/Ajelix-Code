// Regression: tool rows leaked the sandbox mount path. A bash chip read
// "cd /mnt/workspace; python -c ..." — /mnt/workspace is an implementation
// detail of the sandbox; the user's tree is "the workspace". Assistant prose
// had the same leak and was fixed earlier; tool rows were missed.
import { describe, it, expect } from 'vitest';
import { commandChip, scrubSandboxPaths } from './toolVerbs.js';

const bash = (command) => ({ name: 'bash', arguments: JSON.stringify({ command }) });

describe('scrubSandboxPaths', () => {
  it('rewrites the mount root to /workspace', () => {
    expect(scrubSandboxPaths('cd /mnt/workspace; python -c "x"'))
      .toBe('cd /workspace; python -c "x"');
    expect(scrubSandboxPaths('/mnt/workspace/safe AI meta/a.png'))
      .toBe('/workspace/safe AI meta/a.png');
  });

  it('leaves a bare /mnt alone — the agent really did list it', () => {
    expect(scrubSandboxPaths('ls -A /mnt')).toBe('ls -A /mnt');
  });

  it('does not touch unrelated paths', () => {
    expect(scrubSandboxPaths('ls /mnt/other')).toBe('ls /mnt/other');
    expect(scrubSandboxPaths('echo hello')).toBe('echo hello');
  });

  it('handles empty input', () => {
    expect(scrubSandboxPaths('')).toBe('');
    expect(scrubSandboxPaths(null)).toBe(null);
  });
});

describe('bash command chip', () => {
  it('shows /workspace instead of the mount path', () => {
    expect(commandChip(bash('cd /mnt/workspace; python -c "print(1)"')))
      .toBe('cd /workspace; python -c "print(1)"');
  });

  it('keeps a command with no mount path unchanged', () => {
    expect(commandChip(bash('git status'))).toBe('git status');
  });
});
