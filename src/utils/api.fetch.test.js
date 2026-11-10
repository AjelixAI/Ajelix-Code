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

  it('writes a folder batch to per-file paths with monotonic save progress', async () => {
    const calls = [];
    window.__TAURI_INTERNALS__.invoke = async (command, args) => {
      if (command === 'app_bootstrap') return { activeProject: { id: 'project-1' }, projects: [] };
      calls.push({ command, args });
      return {};
    };
    const form = new FormData();
    form.append('path', '');
    form.append('dirs', 'docs');
    form.append('dirs', 'docs/sub');
    form.append('file', new File(['a'], 'a.txt'));
    form.append('filePath', 'docs');
    form.append('file', new File(['bb'], 'b.txt'));
    form.append('filePath', 'docs/sub');
    const bytes = [];
    const saved = [];

    const result = await api('/api/storage/upload-batch?scope=project%3Aproject-1', {
      method: 'POST', body: form,
      onProgress: value => bytes.push(value),
      onServerProgress: (done, total) => saved.push([done, total]),
    });

    expect(result.uploaded).toEqual(['docs/a.txt', 'docs/sub/b.txt']);
    expect(calls.filter(call => call.command === 'fs_write_bytes').map(call => call.args.path))
      .toEqual(['docs/a.txt', 'docs/sub/b.txt']);
    expect(bytes).toEqual([1, 3]);
    expect(saved).toEqual([[1, 2], [2, 2]]);
  });

  it('returns the latest bounded history page with todos and an older-page cursor', async () => {
    const messages = Array.from({ length: 205 }, (_, index) => ({
      id: `m-${index}`, role: index % 2 ? 'assistant' : 'user', content: String(index),
      createdAt: new Date(index * 1000).toISOString(), parentMessageId: null,
    }));
    window.__TAURI_INTERNALS__.invoke = async command => {
      if (command === 'chat_get') return { chat: { id: 'chat-1' }, messages, updates: [] };
      if (command === 'tasks_list') return [{ id: 'todo-1', content: 'Verify', status: 'pending' }];
      throw new Error(`unexpected command ${command}`);
    };

    const latest = await api('/api/chats/chat-1');
    expect(latest.messages).toHaveLength(200);
    expect(latest.messages[0].id).toBe('m-5');
    expect(latest.messages.at(-1).id).toBe('m-204');
    expect(latest.hasMore).toBe(true);
    expect(latest.todos[0].content).toBe('Verify');

    const older = await api(`/api/chats/chat-1?before=${encodeURIComponent(latest.messages[0].createdAt)}&limit=200`);
    expect(older.messages.map(message => message.id)).toEqual(['m-0', 'm-1', 'm-2', 'm-3', 'm-4']);
    expect(older.hasMore).toBe(false);
  });

  it('preserves existing workspace fields when saving project settings', async () => {
    const existing = {
      id: 'project-1', name: 'Old name', path: '/tmp/project',
      createdAt: '2026-01-01', updatedAt: '2026-01-01',
      context: 'old instructions', colorHex: '#123456', iconDataUrl: 'data:image/png;base64,abc',
    };
    let saved;
    window.__TAURI_INTERNALS__.invoke = async (command, args) => {
      if (command === 'app_bootstrap') return { activeProject: existing, projects: [existing] };
      if (command === 'project_update') {
        saved = args.project;
        return { ...args.project, updatedAt: '2026-11-10' };
      }
      throw new Error(`unexpected command ${command}`);
    };

    const result = await api('/api/projects/project-1', {
      method: 'PUT',
      body: { name: 'New name', context: 'new instructions' },
    });

    expect(saved).toMatchObject({
      id: 'project-1', path: '/tmp/project', name: 'New name',
      context: 'new instructions', colorHex: '#123456',
      iconDataUrl: 'data:image/png;base64,abc',
    });
    expect(result.context).toBe('new instructions');
  });

  it('short-circuits declared steering before project or send side effects', async () => {
    const calls = [];
    window.__TAURI_INTERNALS__.invoke = async (command, args) => {
      calls.push({ command, args });
      return {};
    };

    const result = await api('/api/agent/general-agent/messages', {
      method: 'POST',
      body: { chatId: 'chat-1', content: 'change course', steer: true },
    });

    expect(result).toEqual({ chatId: 'chat-1', status: 'steered' });
    expect(calls).toEqual([{ command: 'steer_run', args: { chatId: 'chat-1', content: 'change course' } }]);
  });

  it('synchronizes the queue stop flag without delivering message content', async () => {
    const calls = [];
    window.__TAURI_INTERNALS__.invoke = async (command, args) => {
      calls.push({ command, args });
      return {};
    };

    const result = await api('/api/agent/chat-1/steer', { method: 'PUT', body: { pending: false } });

    expect(result).toEqual({ pending: false });
    expect(calls).toEqual([{ command: 'steer_sync', args: { chatId: 'chat-1', pending: false } }]);
  });
});
