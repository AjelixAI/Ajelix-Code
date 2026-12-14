// @vitest-environment happy-dom
import { describe, it, expect, beforeEach, vi } from 'vitest';
import { mount, flushPromises } from '@vue/test-utils';
import { createPinia, setActivePinia } from 'pinia';
import { createRouter, createMemoryHistory } from 'vue-router';

const { invokeMock } = vi.hoisted(() => ({ invokeMock: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: invokeMock }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}) }));

import Login from './Login.vue';
import { useSessionStore } from '../stores/session.js';

function createTestRouter() {
  return createRouter({
    history: createMemoryHistory(),
    routes: [
      { path: '/login', component: Login },
      { path: '/', component: { template: '<div>chat</div>' } },
    ],
  });
}

beforeEach(() => {
  invokeMock.mockReset();
  setActivePinia(createPinia());
  window.__TAURI_INTERNALS__ = {};
});

describe('Login onboarding', () => {
  it('allows configuring a local Ollama endpoint without Ajelix Cloud sign-in', async () => {
    const session = useSessionStore();
    session.status = 'unauthed';
    const router = createTestRouter();
    await router.push('/login');
    await router.isReady();

    invokeMock.mockImplementation(async (cmd, args) => {
      if (cmd === 'provider_config_save') {
        expect(args.config.enabled).toBe(true);
        expect(args.config.preset).toBe('ollama');
        expect(args.config.baseUrl).toBe('http://localhost:11434/v1');
        return { enabled: true, preset: 'ollama', baseUrl: 'http://localhost:11434/v1', defaultModel: '', hasApiKey: false };
      }
      if (cmd === 'auth_status') {
        return { signedIn: true, account: { displayName: 'Ollama', org: 'local' } };
      }
      if (cmd === 'workspace_get') {
        return { id: 'local', name: 'Workspace' };
      }
      throw new Error(`unexpected command ${cmd}`);
    });

    const wrapper = mount(Login, {
      global: { plugins: [router] },
    });

    // Expand local server card
    const localBtn = wrapper.findAll('button').find((b) => b.text().includes('Connect your own server'));
    expect(localBtn).toBeTruthy();
    await localBtn.trigger('click');

    // Click Connect
    const saveBtn = wrapper.findAll('button').find((b) => b.text().trim() === 'Connect');
    expect(saveBtn).toBeTruthy();
    await saveBtn.trigger('click');
    await flushPromises();

    expect(invokeMock).toHaveBeenCalledWith('provider_config_save', expect.anything());
    expect(invokeMock).not.toHaveBeenCalledWith('auth_sign_in', expect.anything());
    expect(router.currentRoute.value.path).toBe('/');
  });

  it('triggers Ajelix Cloud sign-in when chosen', async () => {
    const session = useSessionStore();
    session.status = 'unauthed';
    const router = createTestRouter();
    await router.push('/login');
    await router.isReady();

    invokeMock.mockImplementation(async (cmd) => {
      if (cmd === 'auth_sign_in') return {};
      if (cmd === 'auth_status') return { signedIn: true, account: { displayName: 'Ada' } };
      if (cmd === 'workspace_get') return { id: 'local', name: 'Workspace' };
      throw new Error(`unexpected command ${cmd}`);
    });

    const wrapper = mount(Login, {
      global: { plugins: [router] },
    });

    const signInBtn = wrapper.findAll('button').find((b) => b.text().includes('Continue with Ajelix'));
    expect(signInBtn).toBeTruthy();
    await signInBtn.trigger('click');
    await flushPromises();

    expect(invokeMock).toHaveBeenCalledWith('auth_sign_in');
    expect(router.currentRoute.value.path).toBe('/');
  });

  it('disables Test and Connect for remote presets until an API key is provided', async () => {
    const session = useSessionStore();
    session.status = 'unauthed';
    const router = createTestRouter();
    await router.push('/login');
    await router.isReady();

    const wrapper = mount(Login, { global: { plugins: [router] } });
    const localBtn = wrapper.findAll('button').find((b) => b.text().includes('Connect your own server'));
    await localBtn.trigger('click');

    const customChip = wrapper.findAll('button').find((b) => b.text().trim() === 'Custom');
    await customChip.trigger('click');
    await wrapper.find('#login-url').setValue('https://api.example.com/v1');

    const testBtn = wrapper.findAll('button').find((b) => b.text().trim() === 'Test');
    const connectBtn = wrapper.findAll('button').find((b) => b.text().trim() === 'Connect');
    expect(testBtn.attributes('disabled')).toBeDefined();
    expect(connectBtn.attributes('disabled')).toBeDefined();

    await wrapper.find('#login-key').setValue('sk-test-key');
    expect(testBtn.attributes('disabled')).toBeUndefined();
    expect(connectBtn.attributes('disabled')).toBeUndefined();
  });

  it('shows a warning state when a BYOK test connects with 0 models', async () => {
    const session = useSessionStore();
    session.status = 'unauthed';
    const router = createTestRouter();
    await router.push('/login');
    await router.isReady();

    invokeMock.mockImplementation(async (cmd) => {
      if (cmd === 'provider_config_test') {
        return { ok: true, modelsCount: 0, sampleModels: [], error: null };
      }
      throw new Error(`unexpected command ${cmd}`);
    });

    const wrapper = mount(Login, { global: { plugins: [router] } });
    const localBtn = wrapper.findAll('button').find((b) => b.text().includes('Connect your own server'));
    await localBtn.trigger('click');

    const testBtn = wrapper.findAll('button').find((b) => b.text().trim() === 'Test');
    await testBtn.trigger('click');
    await flushPromises();

    const status = wrapper.find('.login-status');
    expect(status.exists()).toBe(true);
    expect(status.classes()).toContain('is-warn');
    expect(status.text()).toContain('no models found');
  });

  it('appends &from=desktop on trial setup and shows waiting state for non-admin members', async () => {
    const session = useSessionStore();
    session.status = 'needs_billing';
    session.billing = { needsSubscriptionSetup: true, canManageBilling: true };
    const router = createTestRouter();
    await router.push('/login');
    await router.isReady();

    invokeMock.mockResolvedValue(undefined);

    const adminWrapper = mount(Login, { global: { plugins: [router] } });
    const startBtn = adminWrapper.findAll('button').find((b) => b.text().includes('Start 7-day free trial'));
    expect(startBtn).toBeTruthy();
    await startBtn.trigger('click');
    expect(invokeMock).toHaveBeenCalledWith('open_external_url', {
      url: 'https://console.ajelix.com/?startTrial=1&from=desktop',
    });
    adminWrapper.unmount();

    session.billing = { needsSubscriptionSetup: true, canManageBilling: false };
    const memberWrapper = mount(Login, { global: { plugins: [router] } });
    expect(memberWrapper.text()).toContain('Waiting for workspace activation');
    expect(memberWrapper.text()).toContain('Ask your organization admin to start the trial or activate billing.');
    expect(memberWrapper.text()).not.toContain('Start 7-day free trial');
    expect(memberWrapper.text()).toContain('Check again');
    expect(memberWrapper.text()).toContain('Use local server');
    memberWrapper.unmount();
  });
});
