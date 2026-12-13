// @vitest-environment happy-dom
// The agent model picker offers ONLY Agentic models.
//
// An agent is a reasoning loop: it needs a model that takes text and emits text
// or tool calls. The catalog carries ASR, embedders, rerankers, OCR, the image
// generator and the guardrail classifier alongside the chat models, so an
// unfiltered picker let an agent be pinned to something that cannot run — and
// the failure surfaced later as a broken run rather than at the moment of
// choosing. Category is the platform's own grouping and is what Cloud Chat
// filters on for exactly this reason.
import { describe, it, expect, vi, beforeEach } from 'vitest';
import { mount, flushPromises } from '@vue/test-utils';
import { reactive } from 'vue';

const CATALOG = [
  { id: 'ajelix-asr', displayName: 'ASR', category: 'Audio' },
  { id: 'ajelix-embed', displayName: 'Embed', category: 'Retrieval' },
  { id: 'ajelix-rerank', displayName: 'Rerank', category: 'Retrieval' },
  { id: 'ajelix-decider', displayName: 'Decider', category: 'Decision' },
  { id: 'ajelix-image', displayName: 'Image Gen', category: 'Image' },
  { id: 'ajelix-ocr', displayName: 'OCR', category: 'Vision' },
  { id: 'ajelix-amber', displayName: 'Amber', category: 'Agentic', official: true },
  { id: 'onyx-9b', displayName: 'Onyx 9B', category: 'Agentic', official: true },
];

const store = reactive({ modelCatalog: [...CATALOG], loadModelCatalog: vi.fn() });
vi.mock('../stores/chat.js', () => ({ useChatStore: () => store }));
vi.mock('../ui/toast.js', () => ({ useToast: () => ({ add: vi.fn(), remove: vi.fn() }) }));
vi.mock('../ui/confirm.js', () => ({ useConfirm: () => ({ require: vi.fn() }) }));

import AgentEditorDialog from './AgentEditorDialog.vue';

async function open(agent = null) {
  const w = mount(AgentEditorDialog, {
    props: {
      // Mount CLOSED, then open: the component builds its form in
      // , which does not fire for the initial value.
      open: false,
      agent,
    },
    global: {
      stubs: {
        Teleport: true,
        // WsDialog teleports + gates on open; render its slot inline so the
        // picker is queryable.
        WsDialog: { template: '<div><slot name="title" /><slot /></div>' },
      },
    },
  });
  await flushPromises();
  await w.setProps({ open: true });
  await flushPromises();
  return w;
}

async function optionValues(w) {
  await w.find('#agent-model').trigger('click');
  await flushPromises();
  return w.findAll('[data-model-id]').map(o => o.attributes('data-model-id'));
}

describe('agent model picker', () => {
  it('offers agentic models and the workspace default only', async () => {
    const w = await open();
    const values = await optionValues(w);

    expect(values).toContain('ajelix-amber');
    expect(values).toContain('onyx-9b');
    // No empty "workspace default": nothing writes settings.default_model, and
    // it resolved to the first catalog model anyway — the one already listed.
    expect(values).not.toContain('');
    for (const nonAgentic of ['ajelix-asr', 'ajelix-embed', 'ajelix-rerank', 'ajelix-decider', 'ajelix-image', 'ajelix-ocr']) {
      expect(values, `${nonAgentic} must not be selectable`).not.toContain(nonAgentic);
    }
    w.unmount();
  });

  // A badge on EVERY row distinguishes nothing. Once the picker drew from a
  // single catalog, "· official" appeared on all of them — pure clutter.
  it('does not mark models as official', async () => {
    const w = await open();
    await w.find('#agent-model').trigger('click');
    await flushPromises();
    const labels = w.findAll('[data-model-id]').map(o => o.text());
    expect(labels.some(l => /official/i.test(l))).toBe(false);
    w.unmount();
  });

  // The dropdown must open on a real model, not an empty placeholder. The first
  // Agentic entry (ajelix-amber) is what the empty value resolved to, so the
  // form should simply hold it.
  it('preselects the first agentic model for a new agent', async () => {
    const w = await open();
    const trigger = w.find('#agent-model');
    expect(trigger.attributes('data-value')).toBe('ajelix-amber');
    w.unmount();
  });

  it('keeps an already-pinned non-agentic model selectable so saving does not silently swap it', async () => {
    const w = await open({ key: 'legacy', name: 'Legacy', model: 'ajelix-embed' });
    const values = await optionValues(w);
    expect(values).toContain('ajelix-embed');
    w.unmount();
  });
});
