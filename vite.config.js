import { defineConfig } from 'vite';
import vue from '@vitejs/plugin-vue';
import { fileURLToPath, URL } from 'node:url';

export default defineConfig({
  plugins: [vue()],
  resolve: { alias: { '@': fileURLToPath(new URL('./src', import.meta.url)) } },
  build: { target: 'es2022', chunkSizeWarningLimit: 700 },
  server: {
    port: 5180,
    strictPort: true,
    watch: {
      // NEVER watch Rust build output. `tauri dev` recompiles while Vite's
      // watcher is running; cargo rewrites target/debug/deps/*.dll mid-link,
      // and watching that path kills the dev server outright with
      // EBUSY: resource busy or locked. The frontend never imports from
      // target/, so ignoring it costs nothing and removes the crash.
      ignored: ['**/target/**', '**/src-tauri/target/**', '**/.git/**'],
    },
  },
  test: { environment: 'happy-dom', include: ['src/**/*.test.js'] },
});
