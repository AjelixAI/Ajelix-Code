import { defineConfig } from 'vitest/config';
import vue from '@vitejs/plugin-vue';

// Unit + light component tests. The Vue plugin is imported lazily INTO the
// test config (never into the production vite.config) — pure tests run in
// node; DOM tests opt in via `@vitest-environment happy-dom`.
export default defineConfig({
  plugins: [vue()],
  test: {
    environment: 'node',
    include: ['src/**/*.test.js'],
  },
});
