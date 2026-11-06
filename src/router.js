import { createRouter, createWebHistory } from 'vue-router';
import { invoke } from '@tauri-apps/api/core';
import { useSessionStore } from './stores/session.js';

const routes = [
  { path: '/login', name: 'login', component: () => import('./pages/Login.vue'), meta: { public: true } },
  { path: '/', name: 'chat', component: () => import('./pages/Chat.vue') },
  // DEV-ONLY design lab: fixture-rendered shell for pixel-parity checks
  // against the reference mockup; tree-shaken from production builds.
  ...(import.meta.env.DEV ? [{ path: '/lab', component: () => import('./dev/LabDashboard.vue') }] : []),
  { path: '/:pathMatch(.*)*', redirect: '/' },
];

export const router = createRouter({
  history: createWebHistory(),
  routes,
});

// Session gate: /api/me on first navigation.
//   • Unauthenticated (401) → go STRAIGHT to the IdP's login page (full-page
//     OIDC challenge). There is deliberately NO local login form: auth.ajelix.com
//     hosts the one credentials surface (server-rendered, rate-limited,
//     lockout-protected) — a second form here would be a redundant, weaker copy.
//   • Transient outage (5xx/network at boot, not a 401) → the SPA /login page
//     renders its Retry card; the user is NOT bounced to the IdP for an outage.
async function gotoIdpLogin() {
  // Show the account page immediately; the native flow continues in the system
  // browser and reloads the app after the loopback callback succeeds.
  void invoke('auth_sign_in').then(() => window.location.reload()).catch(() => {});
  return { path: '/login' };
}
router.beforeEach(async (to) => {
  if (to.path === '/lab') return true;   // design lab: never gated
  const session = useSessionStore();
  if (session.status === 'loading') await session.init();
  // Re-probe once per navigation; success flips to 'authed'.
  if (session.status === 'error') await session.retry();
  if (session.status === 'authed') {
    return to.meta.public ? { path: '/' } : true;
  }
  // Probe still failing (outage) → the local status page (public meta), never
  // a protected route and never the IdP — an outage is not a login problem.
  if (session.status === 'error') return to.meta.public ? true : { path: '/login' };
  if (to.meta.public) return true;
  return gotoIdpLogin();
});
