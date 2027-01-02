// @vitest-environment happy-dom
import { describe, it, expect, vi, afterEach } from 'vitest';
import {
  sanitizeExportFilename,
  fetchAllChatMessages,
  formatChatMarkdown,
  downloadMarkdownBlob,
} from './exportMarkdown.js';

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe('exportMarkdown (desktop)', () => {
  it('sanitizes filenames cleanly including Unicode titles and empty fallbacks', () => {
    expect(sanitizeExportFilename('Violet Animated Sound Wave')).toBe('Violet-Animated-Sound-Wave.md');
    expect(sanitizeExportFilename('已改动内容: test/file?')).toBe('已改动内容-test-file.md');
    expect(sanitizeExportFilename('///???***')).toBe('chat.md');
  });

  it('requests full history (?all=1) and paginates backwards when server returns hasMore', async () => {
    const calls = [];
    const apiFetch = vi.fn(async (url) => {
      calls.push(url);
      if (!url.includes('before=')) {
        return {
          hasMore: true,
          messages: [
            { id: 'm3', role: 'user', content: 'later', createdAt: '2027-01-02T10:02:00.000Z' },
          ],
        };
      }
      return {
        hasMore: false,
        messages: [
          { id: 'm1', role: 'user', content: 'earlier', createdAt: '2027-01-02T10:00:00.000Z' },
        ],
      };
    });
    const all = await fetchAllChatMessages('c1', apiFetch);
    expect(calls[0]).toBe('/api/chats/c1?all=1&limit=200');
    expect(all.map(m => m.id)).toEqual(['m1', 'm3']);
  });

  it('defers URL.revokeObjectURL so large blobs are not killed synchronously', () => {
    vi.useFakeTimers();
    vi.spyOn(URL, 'createObjectURL').mockReturnValue('blob:desktop-large');
    const revokeSpy = vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => {});
    const clickSpy = vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => {});

    downloadMarkdownBlob('huge.md', '# Big\n'.repeat(5000), { revokeDelayMs: 60000 });
    expect(clickSpy).toHaveBeenCalledTimes(1);
    expect(revokeSpy).not.toHaveBeenCalled();

    vi.advanceTimersByTime(60000);
    expect(revokeSpy).toHaveBeenCalledWith('blob:desktop-large');
  });

  it('formats assistant reasoning and skips checkpoint rows', () => {
    const md = formatChatMarkdown('Session', [
      { role: 'user', content: 'Fix bug' },
      { role: 'assistant', isCheckpoint: true, content: 'checkpoint' },
      { role: 'assistant', reasoning: 'Checked logs', content: 'Done' },
    ]);
    expect(md).toContain('**AjelixCode**:');
    expect(md).toContain('Checked logs');
    expect(md).toContain('Done');
    expect(md).not.toContain('checkpoint');
  });
});
