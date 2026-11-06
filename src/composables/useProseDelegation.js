// useProseDelegation.js — click/keyboard delegation for the controls embedded
// in the model's rendered prose (v-html: chips, copy buttons, file pills).
// The markup is generated inside renderMarkdown, so Vue can't bind it — one
// root click + one root keydown handler resolve targets via closest().
import { useChatStore } from '../stores/chat.js';
import { useToast } from 'primevue/usetoast';

export function useProseDelegation() {
  const chat = useChatStore();
  const toast = useToast();

  function onProseClick(e) {
    // artifact chip (hoisted code block ≥5 lines) → shared preview dock
    const chip = e.target && e.target.closest ? e.target.closest('.artifact-chip[data-lc]') : null;
    if (chip) {
      e.preventDefault();
      chat.openArtifact(chip.getAttribute('data-lc'));
      return;
    }
    // Code-card copy affordance (delegated like every v-html control — the
    // markup is generated inside renderMarkdown, so Vue can't bind it).
    // data-copy holds the raw source (&#10; = newline); clipboard write +
    // Toast confirm, same as the row Copy button.
    const copyBtn = e.target && e.target.closest ? e.target.closest('.code-copy[data-copy]') : null;
    if (copyBtn) {
      e.preventDefault();
      e.stopPropagation();
      // Decode &amp; FIRST: a later replace of a named entity (&quot; etc.)
      // must not act on text the author wrote as &amp;quot; (the old
      // &amp;-last order corrupted copies of code containing entity text).
      const text = copyBtn.getAttribute('data-copy').replace(/&amp;/g, '&').replace(/&#10;/g, '\n').replace(/&quot;/g, '"');
      navigator.clipboard?.writeText(text).then(() => {
        toast.add({ severity: 'success', summary: 'Copied', detail: '', life: 2000 });
      }).catch(() => {});
      return;
    }
    const el = e.target && e.target.closest ? e.target.closest('.file-pill-inline[data-file-path]') : null;
    if (!el) return;
    e.preventDefault();
    let path = el.getAttribute('data-file-path');
    if (!path) return;
    // DECODE FIRST. The pill attribute carries the path exactly as it appeared
    // in the markdown, which may be percent-encoded ("Sales%20Forecast.xlsx").
    // The dock then puts it through URLSearchParams, which encodes the '%' a
    // second time (%2520), so the server received a literal "%20" filename and
    // answered 404 — "Failed to load file content" for a file that exists
    // (reported live 2026-10-27). Decoding here makes the wire path the real
    // one, and URLSearchParams then encodes it exactly once.
    try { path = decodeURIComponent(path); } catch { /* bare '%' — use as-is */ }
    path = path.replace(/\\/g, '/').replace(/^\/mnt\/(?:workspace\/)?/, '');
    if (!path) return;
    chat.previewFile = { path, name: path.split('/').pop(), size: null };
  }

  // Keyboard activation for the v-html chip affordances (role="button" +
  // tabindex): Enter AND Space both take the chip's click path (Space needs
  // preventDefault or the press scrolls the page).
  function onChipKeydown(e) {
    if (e.key !== 'Enter' && e.key !== ' ') return;
    const el = e.target && e.target.closest
      ? e.target.closest('.artifact-chip[data-lc], .file-pill-inline[data-file-path]')
      : null;
    if (!el) return;
    e.preventDefault();
    onProseClick(e);
  }

  return { onProseClick, onChipKeydown };
}
