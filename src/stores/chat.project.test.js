// @vitest-environment happy-dom
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { createPinia, setActivePinia } from 'pinia';

const oldProject = { id: 'old', name: 'Old', path: '/old' };
const gpuProject = { id: 'gpu', name: 'GPU Chip Lab', path: '/gpu' };
let store;

beforeEach(async () => {
  vi.resetModules();
  const storage = new Map([['aj.meta', JSON.stringify({ projectId: 'old' })]]);
  vi.stubGlobal('localStorage', {
    getItem: key => storage.get(key) ?? null,
    setItem: (key, value) => storage.set(key, String(value)),
    removeItem: key => storage.delete(key),
  });
  window.__TAURI_INTERNALS__ = {
    invoke: async command => {
      if (command === 'app_bootstrap') {
        return { activeProject: gpuProject, projects: [oldProject, gpuProject], settings: {} };
      }
      if (command === 'chat_list') return [];
      if (command === 'project_open') return gpuProject;
      throw new Error(`unexpected command ${command}`);
    },
  };
  setActivePinia(createPinia());
  const mod = await import('../stores/chat.js');
  store = mod.useChatStore();
});

afterEach(() => {
  delete window.__TAURI_INTERNALS__;
  vi.unstubAllGlobals();
});

describe('project selection', () => {
  it('prefers the backend active project over stale persisted UI state', async () => {
    store.activeProject = oldProject;
    await store.loadProjects();
    expect(store.activeProject.id).toBe('gpu');
    expect(store.projectId).toBe('gpu');
  });

  it('synchronizes project switches with the backend', async () => {
    const calls = [];
    window.__TAURI_INTERNALS__.invoke = async (command, args) => {
      calls.push({ command, args });
      if (command === 'project_open') return gpuProject;
      if (command === 'chat_list') return [];
      if (command === 'app_bootstrap') return { activeProject: gpuProject, projects: [gpuProject], settings: {} };
      throw new Error(`unexpected command ${command}`);
    };
    store.switchProject(gpuProject);
    await new Promise(resolve => setTimeout(resolve, 20));
    expect(calls).toContainEqual({ command: 'project_open_folder', args: { path: '/gpu' } });
  });

  it('switches activeProject when loadHistory opens a chat from another project', async () => {
    const calls = [];
    window.__TAURI_INTERNALS__.invoke = async (command, args) => {
      calls.push({ command, args });
      if (command === 'app_bootstrap') {
        return { activeProject: gpuProject, projects: [oldProject, gpuProject], settings: {} };
      }
      if (command === 'chat_get') {
        return { chat: { id: 'c-old', projectId: 'old', topic: 'Old thread' }, messages: [] };
      }
      if (command === 'tasks_list') return [];
      if (command === 'project_open_folder') return oldProject;
      throw new Error(`unexpected command ${command}`);
    };

    await store.loadProjects();
    expect(store.activeProject.id).toBe('gpu');

    store.chats = [{ id: 'c-old', projectId: 'old', topic: 'Old thread' }];
    await store.loadHistory('c-old', 'Old thread');

    expect(store.activeProject.id).toBe('old');
    expect(store.projectId).toBe('old');
    expect(calls).toContainEqual({ command: 'project_open_folder', args: { path: '/old' } });
  });

  it('switches activeProject from chat_get response even when chat is not cached in sidebar list', async () => {
    window.__TAURI_INTERNALS__.invoke = async (command) => {
      if (command === 'app_bootstrap') {
        return { activeProject: gpuProject, projects: [oldProject, gpuProject], settings: {} };
      }
      if (command === 'chat_get') {
        return { chat: { id: 'c-sub', projectId: 'old', topic: 'Uncached thread' }, messages: [] };
      }
      if (command === 'tasks_list') return [];
      if (command === 'project_open_folder') return oldProject;
      throw new Error(`unexpected command ${command}`);
    };

    await store.loadProjects();
    expect(store.activeProject.id).toBe('gpu');
    store.chats = [];
    await store.loadHistory('c-sub', 'Uncached thread');

    expect(store.activeProject.id).toBe('old');
    expect(store.projectId).toBe('old');
  });
});
