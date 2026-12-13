// @vitest-environment happy-dom
// WsIconButton's `disabled` must be real, not decorative.
//
// MessageActions relies on it to keep Retry/Edit inert during an agent run.
// Before this prop existed, call sites passed :disabled and it fell through
// $attrs to the <button>: natively disabled (browsers drop the click) but with
// no visual state, so a blocked action looked like a broken button. The prop
// exists for the styling and the explicit contract; the click blocking is the
// browser's, which this pins.
import { describe, it, expect, vi } from 'vitest';
import { mount } from '@vue/test-utils';
import WsIconButton from './WsIconButton.vue';

const mountBtn = (props) => mount(WsIconButton, {
  props: { icon: 'pencil', label: 'Edit', ...props },
  global: { directives: { tooltip: {} }, stubs: { WsIcon: true } },
});

describe('WsIconButton disabled', () => {
  it('natively disables the button and blocks the click emit', async () => {
    const w = mountBtn({ disabled: true });
    const b = w.find('button');
    expect(b.attributes('disabled')).toBeDefined();
    await b.trigger('click');
    expect(w.emitted('click')).toBeFalsy();
    w.unmount();
  });

  it('emits normally when enabled', async () => {
    const w = mountBtn({ disabled: false });
    expect(w.find('button').attributes('disabled')).toBeUndefined();
    await w.find('button').trigger('click');
    expect(w.emitted('click')).toBeTruthy();
    w.unmount();
  });
});
