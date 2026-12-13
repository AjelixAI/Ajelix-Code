import { describe, it, expect } from 'vitest';
import { formatToolName } from './tools.js';

// The display name of a tool is its own id, not a prose renaming. Rows read
// `bash ▸ cargo build`, and an MCP tool keeps its server-qualified name so the
// user can see which server answered.
describe('tool display names', () => {
  it('returns the tool id unchanged', () => {
    expect(formatToolName('bash')).toBe('bash');
    expect(formatToolName('read_file')).toBe('read_file');
  });

  it('keeps MCP names server-qualified', () => {
    expect(formatToolName('context7__resolve-library-id')).toBe('context7__resolve-library-id');
  });
});
