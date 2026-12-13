import { defineConfig, globalIgnores } from 'eslint/config';
import globals from 'globals';
import js from '@eslint/js';
import pluginVue from 'eslint-plugin-vue';
import pluginOxlint from 'eslint-plugin-oxlint';

export default defineConfig([
  {
    name: 'app/files-to-lint',
    files: ['**/*.{vue,js,mjs,jsx}'],
  },
  globalIgnores(['**/dist/**', '**/dist-ssr/**', '**/coverage/**', '**/public/**', '**/target/**']),
  {
    name: 'node-config-files',
    files: ['tailwind.config.js', 'postcss.config.mjs', 'vitest.config.js', 'vite.config.js'],
    languageOptions: { globals: { ...globals.node } },
  },
  {
    languageOptions: {
      globals: { ...globals.browser },
    },
  },
  js.configs.recommended,
  ...pluginVue.configs['flat/essential'],
  {
    name: 'route-views/single-word-names',
    files: ['src/pages/*.vue'],
    rules: { 'vue/multi-word-component-names': 'off' },
  },
  {
    name: 'app/unused-vars-underscore',
    rules: {
      'no-unused-vars': ['error', { argsIgnorePattern: '^_', varsIgnorePattern: '^_', caughtErrorsIgnorePattern: '^_' }],
    },
  },
  ...pluginOxlint.buildFromOxlintConfigFile('.oxlintrc.json'),
]);
