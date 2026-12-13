// @vitest-environment happy-dom
import { describe, it, expect, afterEach } from 'vitest';
import { mount } from '@vue/test-utils';
import { nextTick } from 'vue';
import WsMenu from './WsMenu.vue';
import WsMenuItem from './WsMenuItem.vue';

let wrapper;
let host;

afterEach(() => {
  wrapper?.unmount();
  host?.remove();
  document.body.innerHTML = '';
});

function mountMenuInLayout() {
  host = document.createElement('div');
  host.innerHTML = `
    <div class="sidebar-scroll"><div class="mount-point"></div></div>
    <div class="chat-scroll"></div>
  `;
  document.body.appendChild(host);

  wrapper = mount(WsMenu, {
    attachTo: host.querySelector('.mount-point'),
    slots: {
      trigger: `<template #trigger="{ toggle, open }">
        <button class="trig" :aria-expanded="open" @click="toggle">Add</button>
      </template>`,
      default: `<template #default="{ close }">
        <WsMenuItem @click="close()">New project…</WsMenuItem>
      </template>`,
    },
    global: { components: { WsMenuItem } },
  });

  return {
    sidebarScroll: host.querySelector('.sidebar-scroll'),
    chatScroll: host.querySelector('.chat-scroll'),
  };
}

describe('WsMenu scroll dismissal', () => {
  it('stays open when an unrelated sibling container scrolls (e.g. streaming chat auto-scroll)', async () => {
    const { chatScroll } = mountMenuInLayout();
    await wrapper.find('.trig').trigger('click');
    await nextTick();
    expect(document.body.querySelector('.ws-menu')).not.toBeNull();

    // Streaming transcript scrolls in capture phase on window: must NOT dismiss the menu.
    chatScroll.dispatchEvent(new Event('scroll', { bubbles: false }));
    await nextTick();
    expect(document.body.querySelector('.ws-menu')).not.toBeNull();
  });

  it('closes when an ancestor container of the trigger scrolls', async () => {
    const { sidebarScroll } = mountMenuInLayout();
    await wrapper.find('.trig').trigger('click');
    await nextTick();
    expect(document.body.querySelector('.ws-menu')).not.toBeNull();

    sidebarScroll.dispatchEvent(new Event('scroll', { bubbles: false }));
    await nextTick();
    expect(document.body.querySelector('.ws-menu')).toBeNull();
  });

  it('closes on window resize', async () => {
    mountMenuInLayout();
    await wrapper.find('.trig').trigger('click');
    await nextTick();
    expect(document.body.querySelector('.ws-menu')).not.toBeNull();

    window.dispatchEvent(new Event('resize'));
    await nextTick();
    expect(document.body.querySelector('.ws-menu')).toBeNull();
  });
});
