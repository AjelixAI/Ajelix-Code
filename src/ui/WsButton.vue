<!--
  WsButton — the design system's button.

  Variants (each mirrors a reference-file button exactly):
    ink        → Tool Call Group .btn: ink fill, bg-colored text (confirm actions)
    primary    → dashboard .btn-primary: violet fill (the ONE accent button)
    secondary  → dashboard .btn-secondary: hairline border, transparent
    ghost      → borderless, hover wash (quiet list actions)
    danger     → destructive (red fill)

  Sizes: sm = 24px (inline/code rows) · md = 28px (toolbars) · lg = 32px (forms)
  Press: .ws-press dip. Disabled: opacity .4. Focus ring from base.css.

  Renders a native <button>; attrs fall through (type, disabled, title...).
-->
<script setup>
defineProps({
  variant: { type: String, default: 'secondary' }, // ink | primary | secondary | ghost | danger
  size: { type: String, default: 'md' },           // sm | md | lg
});
</script>

<template>
  <button class="ws-btn ws-btn--press" :class="[`ws-btn--${variant}`, `ws-btn--${size}`]" v-bind="$attrs">
    <slot />
  </button>
</template>

<style scoped>
.ws-btn {
  display: inline-flex; align-items: center; justify-content: center; gap: 8px;
  border: 0; font-weight: 500; font-size: var(--ws-fs-13); line-height: 1;
  white-space: nowrap; cursor: pointer;
  transition: opacity var(--ws-dur-base) ease, background var(--ws-dur-fast) ease,
              color var(--ws-dur-fast) ease, border-color var(--ws-dur-fast) ease,
              transform var(--ws-dur-fast) var(--ws-ease-press);
}
.ws-btn--press:active { transform: scale(.985); }
.ws-btn:disabled { opacity: .4; cursor: not-allowed; transform: none; }

.ws-btn--sm { height: 24px; padding: 0 10px; border-radius: var(--ws-radius-sm); font-size: var(--ws-fs-12); }
.ws-btn--md { height: 28px; padding: 0 14px; border-radius: var(--ws-radius-md); }
.ws-btn--lg { height: 32px; padding: 0 14px; border-radius: var(--ws-radius-md); }

.ws-btn--ink { background: var(--ws-ink); color: var(--ws-bg); }
.ws-btn--ink:hover { opacity: .88; }

.ws-btn--primary { background: var(--ws-primary); color: var(--ws-on-primary); }
.ws-btn--primary:hover { opacity: .9; background: var(--ws-primary-hover); }

.ws-btn--secondary { background: none; border: 1px solid var(--ws-border); color: var(--ws-ink); }
.ws-btn--secondary:hover { background: var(--ws-surface-50); }

.ws-btn--ghost { background: none; color: var(--ws-muted); }
.ws-btn--ghost:hover { background: var(--ws-surface-50); color: var(--ws-ink); }

.ws-btn--danger { background: var(--ws-error); color: #fff; }
.ws-btn--danger:hover { opacity: .9; }
</style>
