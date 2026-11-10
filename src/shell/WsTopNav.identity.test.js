// @vitest-environment happy-dom
// Identity footer: NAME on top, EMAIL beneath.
//
// Reported 2026-11-09: the menu showed "Samanta Mansurova" twice. /api/me
// returns BOTH userName (the IdP display name) and email, but the footer read
// only userName — and rendered it as the name line (split on '@') AND as the
// "email" line.
import { describe, it, expect, vi, beforeEach } from 'vitest';
import { mount } from '@vue/test-utils';
import { createPinia, setActivePinia } from 'pinia';

const userMock = vi.hoisted(() => ({ value: null }));
vi.mock('../stores/session.js', () => ({
  useSessionStore: () => ({
    user: userMock.value,
    orgs: [],
    logout: vi.fn(),
    workspaces: [],
    currentWorkspaceId: null,
  }),
}));
vi.mock('../stores/chat.js', () => ({
  useChatStore: () => ({ activeProject: null, chats: [], agents: [], chatId: null, isStreaming: false }),
}));
vi.mock('../utils/api.js', () => ({
  api: vi.fn(async () => ({})),
  friendlyError: (_e, f) => f,
}));
vi.mock('primevue/usetoast', () => ({ useToast: () => ({ add: vi.fn() }) }));
vi.mock('./useShell.js', () => ({
  useShell: () => ({
    resolvedTheme: { value: 'light' },
    isMobile: { value: false },
    sidebarOpen: { value: true },
    setTheme: vi.fn(),
    toggleSidebar: vi.fn(),
  }),
}));

import WsTopNav from './WsTopNav.vue';

function mountNav() {
  setActivePinia(createPinia());
  return mount(WsTopNav, {
    global: {
      stubs: {
        WsMenu: { template: '<div><slot /></div>' },
        WsMenuItem: { template: '<div class="mi"><slot /></div>' },
        WsMenuDivider: true,
        WsDialog: true, WsInput: true, WsButton: true, WsIcon: true, WsIconButton: true,
        WorkspaceMembersDialog: true,
      },
      directives: { tooltip: {} },
    },
  });
}

beforeEach(() => { userMock.value = null; });

describe('identity footer', () => {
  it('shows the display name and the email on separate lines', () => {
    userMock.value = { userName: 'Samanta Mansurova', email: 'samanta@ajelix.com' };
    const w = mountNav();
    expect(w.find('.tn-id-name').text()).toBe('Samanta Mansurova');
    expect(w.find('.tn-id-mail').text()).toBe('samanta@ajelix.com');
    w.unmount();
  });

  it('never prints the same string twice', () => {
    // The IdP falls back to the email as displayName for users without a name.
    userMock.value = { userName: 'a@b.com', email: 'a@b.com' };
    const w = mountNav();
    expect(w.find('.tn-id-name').text()).toBe('a@b.com');
    expect(w.find('.tn-id-mail').exists()).toBe(false);
    w.unmount();
  });
});
