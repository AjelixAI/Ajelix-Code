import { createRouter, createWebHistory } from 'vue-router';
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

// Session gate: checks local auth_status on first navigation.
//   • Signed in via Ajelix Cloud OR configured with a local/custom endpoint
//     → 'authed', allowed straight into the workspace.
//   • Unauthenticated or transient outage → route to /login so the user can
//     choose between Ajelix Cloud sign-in and a local/custom endpoint without
//     auto-launching an external browser window on boot.
router.beforeEach(async (to) => {
  if (to.path === '/lab') return true;   // design lab: never gated
  const session = useSessionStore();
  if (session.status === 'loading') await session.init();
  // Re-probe once per navigation; success flips to 'authed'.
  if (session.status === 'error') await session.retry();
  if (session.status === 'authed') {
    return to.meta.public ? { path: '/' } : true;
  }
  if (to.meta.public) return true;
  return { path: '/login' };
});
