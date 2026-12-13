// @vitest-environment happy-dom
/**
 * StepStream behaviour.
 *
 * The point of this component is ORDER: a turn must read as prose -> step ->
 * prose -> step in the sequence the agent actually produced it. The old layout
 * collapsed all steps into one card after all prose, which is what made a real
 * session unreadable. These tests pin the ordering, not the styling.
 */
import { describe, it, expect, vi } from 'vitest';
import { mount } from '@vue/test-utils';
import { readFileSync } from 'node:fs';

// ProseBody pulls the chat store for delegation; this component only cares
// about ORDER, so the store is stubbed rather than exercised.
vi.mock('./ProseBody.vue', () => ({
  default: { props: ['markdown'], template: '<div class="prose-stub">{{ markdown }}</div>' },
}));

import StepStream from './StepStream.vue';

const stubs = {
  WsStatusIcon: { template: '<i />' },
  WsIcon: { template: '<i />' },
  WsChip: { template: '<span><slot /></span>' },
  ToolBodyView: { props: ['cmd', 'out', 'text'], template: '<div class="body-stub">{{ out || text }}</div>' },
};

/** A turn shaped like a real one: two sentences with two steps between them. */
function turn() {
  const content = 'Let me look at the file. Then I will change it.';
  return {
    msg: {
      tools: [
        {
          id: 'a', name: 'read_file', status: 'completed',
          arguments: '{"path":"src/app.js"}',
          result: 'const x = 1;',
          imageInsertAfter: 'Let me look at the file.'.length,
        },
        {
          id: 'b', name: 'edit_file', status: 'completed',
          arguments: '{"path":"src/app.js"}',
          result: 'Edited src/app.js (+2 −1)',
          metadata: { added: 2, removed: 1, created: false },
          imageInsertAfter: content.length,
        },
      ],
    },
    contentText: content,
  };
}

describe('StepStream', () => {
  it('interleaves prose and steps in the order they happened', () => {
    const { msg, contentText } = turn();
    const w = mount(StepStream, { props: { msg, contentText }, global: { stubs } });

    const seq = [...w.element.querySelectorAll('.steps-prose, .step-row')]
      .map((el) => (el.classList.contains('steps-prose') ? 'prose' : 'step'));

    // First sentence, then the read, then the second sentence, then the edit.
    expect(seq).toEqual(['prose', 'step', 'prose', 'step']);
    expect(w.text()).toContain('Let me look at the file.');
    expect(w.text()).toContain('Then I will change it.');
  });

  it('never splits a word when a stamp lands mid-token', async () => {
    // Measured in the browser: a stamp 3 characters into "disconnect" rendered
    // "disc" before the step and "onnect." after it. Prose must break cleanly.
    const text = 'Let me verify what happens on client disconnect.';
    const midWord = text.indexOf('disconnect') + 4;
    const w = mount(StepStream, {
      props: {
        msg: {
          tools: [{
            id: 'x', name: 'read_file', status: 'completed',
            arguments: '{"path":"a.py"}', result: 'ok',
            imageInsertAfter: midWord,
          }],
        },
        contentText: text,
      },
      global: { stubs },
    });
    const prose = [...w.element.querySelectorAll('.steps-prose')].map((e) => e.textContent);
    // No fragment may end or begin inside a word.
    for (const piece of prose) {
      expect(piece.trim()).not.toMatch(/^\w*\s*$/); // a lone fragment like "onnect."
    }
    expect(prose.some((p) => /disconnect/.test(p) || /onnect/.test(p))).toBe(true);
    // The word survived intact somewhere, rather than being chopped.
    const joined = prose.join(' ');
    expect(joined).toContain('client');
    expect(joined).not.toMatch(/disc\s+onnect/);
  });

  it('shows added and removed counts on a file step', () => {
    const { msg, contentText } = turn();
    const w = mount(StepStream, { props: { msg, contentText }, global: { stubs } });

    const diff = w.element.querySelector('.step-diff');
    expect(diff).not.toBeNull();
    expect(diff.querySelector('.step-add').textContent).toBe('+2');
    expect(diff.querySelector('.step-del').textContent).toBe('−1');
  });

  it('renders the diff from persisted output when metadata is absent', () => {
    // A reloaded row has no metadata; the counts must still show, or the
    // transcript changes its mind about a diff after refresh.
    const w = mount(StepStream, {
      props: {
        msg: {
          tools: [{
            id: 'c', name: 'write_file', status: 'completed',
            arguments: '{"path":"new.js"}',
            result: 'Wrote new.js (+12)',
            imageInsertAfter: 0,
          }],
        },
        contentText: '',
      },
      global: { stubs },
    });
    const diff = w.element.querySelector('.step-diff');
    expect(diff.querySelector('.step-add').textContent).toBe('+12');
    // A created file has nothing removed, so no dash is rendered.
    expect(diff.querySelector('.step-del')).toBeNull();
  });

  it('falls back to the grouped layout when a turn has no ordering stamps', () => {
    // Legacy rows must not be reordered by guesswork.
    const w = mount(StepStream, {
      props: {
        msg: { tools: [{ id: 'd', name: 'bash', status: 'completed', result: 'ok' }] },
        contentText: 'hello',
      },
      global: { stubs },
    });
    expect(w.find('.steps').exists()).toBe(false);
  });

  it('expands a step to its body on click', async () => {
    const { msg, contentText } = turn();
    const w = mount(StepStream, { props: { msg, contentText }, global: { stubs } });
    const row = w.element.querySelector('.step .step-row');
    expect(w.element.querySelector('.step-body')).toBeNull();
    row.dispatchEvent(new MouseEvent('click', { bubbles: true }));
    await w.vm.$nextTick();
    expect(w.element.querySelector('.step-body')).not.toBeNull();
  });
});

describe('design consistency with the grouped card', () => {
  // User-reported: "it looks cramped and does not look same as before".
  // The cause was invented values (13px rows, 34px height, 8px gap, no card)
  // instead of the anatomy ToolGroup already established. These assertions
  // pin the anatomy at the source level, where the drift happened.
  const read = (p) => readFileSync(p, 'utf8');

  it('rows use the card row anatomy, not bespoke values', () => {
    const css = read('src/chat/ToolStep.vue');
    expect(css).toContain('min-height: var(--ws-row-h)');
    expect(css).toContain('font-size: var(--ws-fs-14)');
    expect(css).toContain('gap: 10px');
    expect(css).toContain('padding: 8px 14px');
    // The invented values that read as cramped.
    expect(css).not.toMatch(/min-height:\s*34px/);
    expect(css).not.toMatch(/\.step-row\s*\{[^}]*font-size:\s*13px/);
  });

  it('step runs sit on the same card surface as the grouped view', () => {
    const css = read('src/chat/StepStream.vue');
    expect(css).toContain('var(--ws-radius-lg)');
    expect(css).toContain('var(--ws-shadow)');
    expect(css).toContain('var(--ws-border)');
  });

  it('prose keeps the turn-body inset so text aligns with the card edge', () => {
    const css = read('src/chat/StepStream.vue');
    // Same 14px inset AssistantRow uses for .prose-wrap.
    expect(css).toMatch(/\.steps-prose\s*\{\s*padding:\s*14px 14px 4px 14px/);
  });
});
