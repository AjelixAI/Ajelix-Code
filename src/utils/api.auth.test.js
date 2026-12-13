// Native invoke-based auth recovery; no BFF, cookie, or browser navigation.
// @vitest-environment happy-dom
import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest';

const { invokeMock } = vi.hoisted(() => ({ invokeMock: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: invokeMock }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}) }));

import { api, ApiError, ApiUnauthorized } from './api.js';

const calls = (name) => invokeMock.mock.calls.filter(([command]) => command === name);
const renameChat = () => api('/api/chats/chat-1/topic', { method: 'PUT', body: { topic: 'Updated' } });

beforeEach(() => {
  invokeMock.mockReset();
  window.__TAURI_INTERNALS__ = {};
});

afterEach(() => {
  delete window.__TAURI_INTERNALS__;
});

describe('desktop api auth retry', () => {
  it('checks native auth once and retries dispatch exactly once while signed in', async () => {
    invokeMock.mockImplementation(async (name) => {
      if (name === 'chat_rename' && calls('chat_rename').length === 1) throw { status: 401, message: 'expired token' };
      if (name === 'auth_status') return { signedIn: true };
      if (name === 'chat_rename') return { id: 'chat-1', topic: 'Updated' };
      throw new Error(`unexpected command ${name}`);
    });

    await expect(renameChat()).resolves.toEqual({ id: 'chat-1', topic: 'Updated' });
    expect(calls('chat_rename')).toHaveLength(2);
    expect(calls('auth_status')).toHaveLength(1);
    expect(calls('auth_sign_in')).toHaveLength(0);
  });

  it('retries the exact native refresh-exhausted error without broad text matching', async () => {
    invokeMock.mockImplementation(async (name) => {
      if (name === 'chat_rename' && calls('chat_rename').length === 1) throw 'unauthorized after one token refresh';
      if (name === 'auth_status') return { signedIn: true };
      if (name === 'chat_rename') return { id: 'chat-1', topic: 'Updated' };
      throw new Error(`unexpected command ${name}`);
    });

    await expect(renameChat()).resolves.toEqual({ id: 'chat-1', topic: 'Updated' });
    expect(calls('chat_rename')).toHaveLength(2);
    expect(calls('auth_status')).toHaveLength(1);
    expect(calls('auth_sign_in')).toHaveLength(0);
  });

  it('uses native sign-in without retrying when signed out', async () => {
    invokeMock.mockImplementation(async (name) => {
      if (name === 'chat_rename') throw { status: 401, message: 'expired token' };
      if (name === 'auth_status') return { signedIn: false };
      if (name === 'auth_sign_in') return {};
      throw new Error(`unexpected command ${name}`);
    });

    await expect(renameChat()).rejects.toBeInstanceOf(ApiUnauthorized);
    expect(calls('chat_rename')).toHaveLength(1);
    expect(calls('auth_status')).toHaveLength(1);
    expect(calls('auth_sign_in')).toHaveLength(1);
  });

  it('uses native sign-in after a second 401 without another status probe', async () => {
    invokeMock.mockImplementation(async (name) => {
      if (name === 'chat_rename') throw { status: 401, message: 'still unauthorized' };
      if (name === 'auth_status') return { signedIn: true };
      if (name === 'auth_sign_in') return {};
      throw new Error(`unexpected command ${name}`);
    });

    await expect(renameChat()).rejects.toBeInstanceOf(ApiUnauthorized);
    expect(calls('chat_rename')).toHaveLength(2);
    expect(calls('auth_status')).toHaveLength(1);
    expect(calls('auth_sign_in')).toHaveLength(1);
  });

  it('does not infer auth failure from broad native error text or redirect', async () => {
    invokeMock.mockRejectedValue('credential provider unavailable; please sign in later');

    await expect(renameChat()).rejects.toMatchObject({ status: 500, message: 'credential provider unavailable; please sign in later' });
    expect(calls('auth_status')).toHaveLength(0);
    expect(calls('auth_sign_in')).toHaveLength(0);
  });

  it('continues to surface structured non-auth errors', async () => {
    invokeMock.mockRejectedValue({ status: 503, message: 'engine unavailable' });

    const attempt = renameChat();
    await expect(attempt).rejects.toBeInstanceOf(ApiError);
    await expect(attempt).rejects.toMatchObject({ status: 503, message: 'engine unavailable' });
  });
});
