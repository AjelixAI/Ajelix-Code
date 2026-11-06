/** @type {import('tailwindcss').Config} */
export default {
  content: [
    './index.html',
    './src/**/*.{vue,js,ts,jsx,tsx}',
    // The markdown library emits shadcn-style utility classes at RUNTIME from
    // its dist chunks (bg-popover, border-border, text-muted-foreground, ...).
    // Without scanning them, Tailwind purges every one — the teleported
    // table-view dropdown rendered with a transparent background, no borders.
    './node_modules/vue-stream-markdown/dist/*.js',
  ],
  darkMode: 'class',
  theme: {
    extend: {
      // B2C 'main' ramp (Ajelix_Portal_Core/_Layout.Agent.cshtml:12-27) — the
      // exact values so both portals read identically.
      colors: {
        main: {
          50: '#f5f3ff', 100: '#ede9fe', 200: '#ddd6fe', 300: '#c4b5fd',
          400: '#a78bfa', 500: '#715cf7', 600: '#6d28d9', 700: '#5b21b6',
          800: '#4c1d95', 900: '#4a044e', 950: '#2e1065',
        },
        // vue-stream-markdown (and any shadcn-styled lib) emits bg-popover,
        // border-border, text-muted-foreground, hover:bg-accent etc. The
        // PrimeUI plugin only provides primary/surface — without these tokens
        // the teleported table-view dropdown rendered with a TRANSPARENT
        // background (class never generated → no card, just floating text).
        // Values reference CSS variables defined via the addBase plugin below
        // (light + dark), matching the chat's existing grays and main ramp.
        popover: 'var(--color-popover)',
        'popover-foreground': 'var(--color-popover-foreground)',
        border: 'var(--color-border)',
        accent: 'var(--color-accent)',
        'accent-foreground': 'var(--color-accent-foreground)',
        muted: 'var(--color-muted)',
        'muted-foreground': 'var(--color-muted-foreground)',
      },
    },
  },
  plugins: [
    // PrimeVue plugin: adds primary/surface color scales aligned with PrimeVue
    // design tokens (https://primevue.org/tailwind/) — Tailwind utilities can
    // style the chat with the exact same palette the components use.
    require('tailwindcss-primeui'),
    // The shadcn-style token variables the colors above reference (light+dark).
    function ({ addBase }) {
      addBase({
        ':root': {
          '--color-popover': '#ffffff',
          '--color-popover-foreground': '#1a1a1e',
          '--color-border': '#e5e7eb',
          '--color-accent': '#f4f4f5',
          '--color-accent-foreground': '#1a1a1e',
          '--color-muted': '#f4f4f5',
          '--color-muted-foreground': '#71717a',
        },
        '.dark': {
          '--color-popover': '#1c1c20',
          '--color-popover-foreground': '#f4f4f5',
          '--color-border': '#2e2e33',
          '--color-accent': '#2e2e33',
          '--color-accent-foreground': '#f4f4f5',
          '--color-muted': '#26262b',
          '--color-muted-foreground': '#a1a1aa',
        },
      });
    },
  ],
};
