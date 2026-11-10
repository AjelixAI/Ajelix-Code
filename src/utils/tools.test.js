import { describe, it, expect } from 'vitest';
import { formatToolName } from './tools.js';

describe('MCP tool display names', () => {
  it('does not repeat an identical server and tool name', () => {
    expect(formatToolName('fetch__fetch')).toBe('Fetch');
    expect(formatToolName('time__TIME')).toBe('Time');
  });

  it('preserves namespaced MCP tools with distinct names', () => {
    expect(formatToolName('context7__resolve-library-id')).toBe('Context7 Resolve-Library-Id');
  });

  it('keeps built-in display names', () => {
    expect(formatToolName('web_search')).toBe('Searched the web');
  });
});
