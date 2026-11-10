// @vitest-environment happy-dom
import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest';

const { invokeMock } = vi.hoisted(() => ({ invokeMock: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: invokeMock }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}) }));

import { api } from './api.js';

const nativeAgent = {
  id: 'agent-1',
  name: 'Reviewer',
  description: 'Reviews code',
  instructions: 'Inspect before editing.',
  model: null,
  tools: ['read_file', 'grep'],
  enabled: true,
  skillIds: [],
  mcpIds: [],
  playbookIds: [],
  createdAt: '2026-01-01',
  updatedAt: '2026-01-01',
};

beforeEach(() => {
  invokeMock.mockReset();
  window.__TAURI_INTERNALS__ = {};
});
afterEach(() => {
  delete window.__TAURI_INTERNALS__;
});

describe('native agent editor contract', () => {
  it('returns exact hardcoded capability definitions without remote discovery', async () => {
    invokeMock.mockImplementation(async command => {
      if (command === 'mcp_list') return [];
      throw new Error(`unexpected command ${command}`);
    });
    const result = await api('/api/agent-definitions/tools');
    const names = result.tools.map(tool => tool.name);
    expect(names).toEqual(expect.arrayContaining([
      'bash', 'read_file', 'grep', 'todo_write', 'question',
      'generate_image', 'memory', 'ocr', 'transcribe', 'web_search',
      'recall', 'skill', 'playbook',
    ]));
    const byName = Object.fromEntries(result.tools.map(tool => [tool.name, tool]));
    expect(byName.generate_image.category).toBe('capability');
    expect(byName.generate_image.description).toContain('Generate an image from a text description.');
    expect(byName.memory.description).toContain('Save a durable fact across chats.');
    expect(byName.ocr.description).toContain('Extract ALL text from a PDF or image');
    expect(byName.transcribe.description).toContain('Transcribe an AUDIO file');
    expect(byName.web_search.description).toContain('Search the web for current information');
    expect(invokeMock.mock.calls.some(call => call[0] === 'agent_tools_catalog')).toBe(false);
  });

  it('maps editor fields and preserves tool policy when saving', async () => {
    let saved;
    invokeMock.mockImplementation(async (command, args) => {
      if (command === 'agents_list') return [nativeAgent];
      if (command === 'agent_save') {
        saved = args.agent;
        return { ...args.agent, updatedAt: '2026-11-10' };
      }
      throw new Error(`unexpected command ${command}`);
    });
    const result = await api('/api/agent-definitions/me/agent-1', {
      method: 'PUT',
      body: {
        displayName: 'Release reviewer',
        description: 'Checks releases',
        systemPromptAppend: 'Be exact.',
        model: null,
        tools: ['bash', 'grep', 'mcp:server-2'],
        enabled: true,
        skillIds: [],
      },
    });
    expect(saved).toMatchObject({
      id: 'agent-1',
      name: 'Release reviewer',
      description: 'Checks releases',
      instructions: 'Be exact.',
      tools: ['bash', 'grep', 'mcp:server-2'],
      mcpIds: ['server-2'],
      enabled: true,
    });
    expect(saved).not.toHaveProperty('displayName');
    expect(saved).not.toHaveProperty('systemPromptAppend');
    expect(result.displayName).toBe('Release reviewer');
    expect(result.systemPromptAppend).toBe('Be exact.');
    expect(result.tools).toEqual(expect.arrayContaining(['bash', 'grep', 'mcp:server-2']));
  });

  it('exposes a saved tool selection back to the editor', async () => {
    invokeMock.mockImplementation(async command => {
      if (command === 'agents_list') return [nativeAgent];
      throw new Error(`unexpected command ${command}`);
    });
    const rows = await api('/api/agent-definitions/me');
    expect(rows[0].tools).toEqual(['read_file', 'grep']);
    expect(rows[0].displayName).toBe('Reviewer');
  });
});
