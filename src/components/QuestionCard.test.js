// Custom-answer option: no editor until selected, then a focused editor inside
// the same option row. Unanswered questions need no red warning footer.
// @vitest-environment happy-dom
import { describe, it, expect, beforeEach } from 'vitest';
import { mount } from '@vue/test-utils';
import { createPinia, setActivePinia } from 'pinia';
import { nextTick } from 'vue';
import QuestionCard from '../components/QuestionCard.vue';

beforeEach(() => {
  setActivePinia(createPinia());
  document.body.innerHTML = '';
});

function entry() {
  return {
    requestId: 'r1', currentIdx: 1, submitting: false, sendError: false,
    questions: [
      { header: 'Task', question: 'What should I do?', options: [{ label: 'Build', description: '' }], custom: true },
      { header: 'Format', question: 'How should it look?', options: [{ label: 'Document', description: '' }, { label: 'Chat', description: '' }], custom: true },
    ],
    selections: [[], ['Document']],
    customText: ['', ''],
  };
}

function mountCard(e = entry()) {
  return mount(QuestionCard, { props: { entry: e }, attachTo: document.body });
}

describe('custom answer choice', () => {
  it('hides the textarea initially and opens it focused inside the choice', async () => {
    const w = mountCard();
    expect(w.find('textarea').exists()).toBe(false);
    const choice = w.find('.qc-custom-choice');
    expect(choice.attributes('aria-expanded')).toBe('false');

    await choice.trigger('click');
    await nextTick();

    const input = w.find('textarea');
    expect(input.exists()).toBe(true);
    expect(choice.attributes('aria-expanded')).toBe('true');
    expect(document.activeElement).toBe(input.element);
    expect(w.props('entry').selections[1]).toEqual([]);
  });

  it('closes and clears custom input when a normal option is picked', async () => {
    const e = entry();
    const w = mountCard(e);
    await w.find('.qc-custom-choice').trigger('click');
    await w.find('textarea').setValue('custom answer');

    await w.find('.qc-opts .q-opt').trigger('click');

    expect(w.find('textarea').exists()).toBe(false);
    expect(e.customText[1]).toBe('');
    expect(e.selections[1]).toEqual(['Document']);
  });

  it('does not render the unanswered warning', () => {
    const w = mountCard();
    expect(w.text()).not.toContain('will be sent as');
    expect(w.find('.qc-unanswered').exists()).toBe(false);
  });
});
