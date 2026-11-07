// @vitest-environment happy-dom
import { describe, it, expect, beforeEach, afterEach } from 'vitest';
import { installDesktopTransport, api } from './api.js';

const originalFetch = window.fetch;

beforeEach(() => {
  window.__TAURI_INTERNALS__ = {
    invoke: async (command, args) => {
      if (command === 'app_bootstrap') {
        return { activeProject: { id: 'project-1', name: 'Project', path: '/tmp/project' }, projects: [] };
      }
      if (command === 'fs_read_bytes') {
        expect(args).toEqual({ projectId: 'project-1', path: 'index.html' });
        return Array.from(new TextEncoder().encode('<h1>Rendered</h1>'));
      }
      throw new Error(`unexpected command ${command}`);
    },
  };
  installDesktopTransport();
});

afterEach(() => {
  delete window.__TAURI_INTERNALS__;
  delete window.__ajelixDesktopFetch;
  window.fetch = originalFetch;
});

describe('desktop fetch transport', () => {
  it('serves raw relative API fetches through native commands', async () => {
    const response = await window.fetch('/api/storage/download?path=index.html&scope=project:project-1');
    expect(response.status).toBe(200);
    expect(await response.text()).toBe('<h1>Rendered</h1>');
  });

  it('maps chat steering to steer_run with chat id and content', async () => {
    const calls = [];
    window.__TAURI_INTERNALS__.invoke = async (command, args) => {
      calls.push({ command, args });
      return {};
    };

    await api('/api/agent/chat-1/steer', { method: 'POST', body: { content: 'change course' } });

    expect(calls).toEqual([{ command: 'steer_run', args: { chatId: 'chat-1', content: 'change course' } }]);
  });
});
