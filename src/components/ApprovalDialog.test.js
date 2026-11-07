// @vitest-environment jsdom
import { describe, it, expect, beforeEach, afterEach } from 'vitest';
import { mount } from '@vue/test-utils';
import ApprovalDialog from './ApprovalDialog.vue';

const request = (requestId, summary) => ({ requestId, chatId: 'chat-1', tool: 'bash', summary });
let wrapper;

beforeEach(() => {
  Object.defineProperty(window, 'matchMedia', {
    configurable: true,
    value: () => ({ matches: false, addEventListener() {}, removeEventListener() {} }),
  });
});

afterEach(() => {
  wrapper?.unmount();
  document.body.innerHTML = '';
});

describe('ApprovalDialog', () => {
  it('shows the pending action and emits allow and deny decisions', async () => {
    wrapper = mount(ApprovalDialog, {
      props: { requests: [request('r1', 'Run shell command: npm test'), request('r2', 'Write app.js')] },
      attachTo: document.body,
    });
    await wrapper.vm.$nextTick();
    expect(document.body.textContent).toContain('Run shell command: npm test');
    expect(document.body.textContent).toContain('+1 more');
    const buttons = [...document.querySelectorAll('button')];
    await buttons.find(button => button.textContent === 'Allow').click();
    await buttons.find(button => button.textContent === 'Deny').click();
    expect(wrapper.emitted('resolve')).toEqual([
      [expect.objectContaining({ requestId: 'r1' }), true],
      [expect.objectContaining({ requestId: 'r1' }), false],
    ]);
  });

  it('blocks duplicate decisions while a request is resolving', async () => {
    wrapper = mount(ApprovalDialog, {
      props: { requests: [request('r1', 'Write app.js')], busyId: 'r1' },
      attachTo: document.body,
    });
    await wrapper.vm.$nextTick();
    const actions = [...document.querySelectorAll('button')].filter(button =>
      ['Allowing…', 'Working…'].includes(button.textContent));
    expect(actions.length).toBe(2);
    expect(actions.every(button => button.disabled)).toBe(true);
  });
});
