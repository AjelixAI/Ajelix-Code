// @vitest-environment happy-dom
import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest';

const { apiMock } = vi.hoisted(() => ({ apiMock: vi.fn() }));
vi.mock('../utils/api.js', () => ({ api: apiMock }));

import { useFileOps } from './useFileOps.js';

beforeEach(() => {
  apiMock.mockReset();
  window.__TAURI_INTERNALS__ = {};
});

afterEach(() => {
  delete window.__TAURI_INTERNALS__;
  vi.useRealTimers();
});

describe('native batched uploads', () => {
  it('surfaces real adapter byte and save progress', async () => {
    apiMock.mockImplementation(async (_path, options) => {
      options.onProgress(1);
      options.onProgress(3);
      options.onServerProgress(1, 2);
      options.onServerProgress(2, 2);
      return { uploaded: ['docs/a.txt', 'docs/sub/b.txt'], failed: [] };
    });
    const ops = useFileOps('project-1', () => {});

    const result = await ops.uploadFiles([
      new File(['a'], 'a.txt'),
      new File(['bb'], 'b.txt'),
    ], 'docs');

    expect(result.uploaded).toEqual(['docs/a.txt', 'docs/sub/b.txt']);
    expect(apiMock).toHaveBeenCalledTimes(1);
    expect(ops.progress.value.bytesSent).toBe(3);
    expect(ops.progress.value.done).toBe(2);
    expect(ops.progress.value.serverDone).toBe(2);
  });

  it('does not retry a permanent native path rejection', async () => {
    apiMock.mockRejectedValue({ status: 400, message: 'bad path' });
    const ops = useFileOps('project-1', () => {});

    await expect(ops.uploadFiles([new File(['x'], 'a.bin')], 'retry'))
      .rejects.toThrow('bad path');
    expect(apiMock).toHaveBeenCalledTimes(1);
  });
});
