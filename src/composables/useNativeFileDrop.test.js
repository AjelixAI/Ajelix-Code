// @vitest-environment happy-dom
import { describe, it, expect, vi, beforeEach } from 'vitest';
import {
  nativeDragState,
  resetNativeDragState,
  hitTestDropTarget,
  handleNativeDragDropEvent,
} from './useNativeFileDrop.js';

function makeDoc(hitMap) {
  return {
    elementsFromPoint: vi.fn((x, y) => hitMap[`${Math.round(x)},${Math.round(y)}`] || []),
  };
}

function makeEl(attrs = {}, parent = null) {
  const el = {
    getAttribute: (name) => (name in attrs ? attrs[name] : null),
    closest(selector) {
      if (selector === '[data-drop-folder]' && 'data-drop-folder' in attrs) return el;
      if (selector === '[data-drop-zone="workspace"]' && attrs['data-drop-zone'] === 'workspace') return el;
      if (selector === '[data-drop-zone="composer"]' && attrs['data-drop-zone'] === 'composer') return el;
      if (selector === '.ws-main' && attrs.class === 'ws-main') return el;
      return parent ? parent.closest(selector) : null;
    },
  };
  return el;
}

beforeEach(() => {
  resetNativeDragState();
});

describe('useNativeFileDrop', () => {
  it('divides physical coordinates by devicePixelRatio and prefers folder rows over workspace root', () => {
    const panel = makeEl({ 'data-drop-zone': 'workspace' });
    const folderRow = makeEl({ 'data-drop-folder': 'videos/raw' }, panel);
    const doc = makeDoc({ '200,100': [folderRow, panel] });

    // Physical (300, 150) at 1.5x DPI -> logical (200, 100)
    const hit = hitTestDropTarget({ x: 300, y: 150 }, doc, { devicePixelRatio: 1.5 });
    expect(hit).toEqual({ zone: 'workspace', folderPath: 'videos/raw' });
  });

  it('routes workspace drops into the hovered folder or root and clears hover state', async () => {
    const panel = makeEl({ 'data-drop-zone': 'workspace' });
    const folderRow = makeEl({ 'data-drop-folder': 'assets' }, panel);
    const doc = makeDoc({
      '100,100': [folderRow, panel],
      '100,200': [panel],
    });
    const onWorkspaceDrop = vi.fn();
    const onComposerDrop = vi.fn();

    await handleNativeDragDropEvent(
      { type: 'enter', paths: ['C:\\Videos\\REKLAMA1.mp4'], position: { x: 100, y: 100 } },
      { onWorkspaceDrop, onComposerDrop, doc, win: { devicePixelRatio: 1 } },
    );
    expect(nativeDragState).toMatchObject({ active: true, zone: 'workspace', folderPath: 'assets' });

    await handleNativeDragDropEvent(
      { type: 'drop', paths: ['C:\\Videos\\REKLAMA1.mp4'], position: { x: 100, y: 100 } },
      { onWorkspaceDrop, onComposerDrop, doc, win: { devicePixelRatio: 1 } },
    );
    expect(onWorkspaceDrop).toHaveBeenCalledWith(['C:\\Videos\\REKLAMA1.mp4'], 'assets');
    expect(onComposerDrop).not.toHaveBeenCalled();
    expect(nativeDragState).toMatchObject({ active: false, zone: null, folderPath: null });

    // Drop on empty workspace panel space targets project root ('')
    await handleNativeDragDropEvent(
      { type: 'drop', paths: ['C:\\Videos\\folder'], position: { x: 100, y: 200 } },
      { onWorkspaceDrop, onComposerDrop, doc, win: { devicePixelRatio: 1 } },
    );
    expect(onWorkspaceDrop).toHaveBeenCalledWith(['C:\\Videos\\folder'], '');
  });

  it('routes drops over the chat stage to the composer and clears state on leave', async () => {
    const stage = makeEl({ class: 'ws-main' });
    const doc = makeDoc({ '50,50': [stage] });
    const onWorkspaceDrop = vi.fn();
    const onComposerDrop = vi.fn();

    await handleNativeDragDropEvent(
      { type: 'over', position: { x: 50, y: 50 } },
      { onWorkspaceDrop, onComposerDrop, doc, win: { devicePixelRatio: 1 } },
    );
    expect(nativeDragState).toMatchObject({ active: true, zone: 'composer', folderPath: null });

    await handleNativeDragDropEvent({ type: 'leave' }, { onWorkspaceDrop, onComposerDrop, doc });
    expect(nativeDragState).toMatchObject({ active: false, zone: null, folderPath: null });

    await handleNativeDragDropEvent(
      { type: 'drop', paths: ['C:\\Videos\\REKLAMA1.mp4'], position: { x: 50, y: 50 } },
      { onWorkspaceDrop, onComposerDrop, doc, win: { devicePixelRatio: 1 } },
    );
    expect(onComposerDrop).toHaveBeenCalledWith(['C:\\Videos\\REKLAMA1.mp4']);
    expect(onWorkspaceDrop).not.toHaveBeenCalled();
  });
});
