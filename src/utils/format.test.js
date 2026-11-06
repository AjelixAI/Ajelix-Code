import { describe, it, expect } from 'vitest';
import { langLabel, formatBytes, pick } from './format.js';

describe('format.langLabel', () => {
  it('maps known ids', () => {
    expect(langLabel('py')).toBe('Python');
    expect(langLabel('yml')).toBe('YAML');
    expect(langLabel('csharp')).toBe('C#');
  });
  it('capitalizes unknown, defaults empty to Code', () => {
    expect(langLabel('rust')).toBe('Rust');
    expect(langLabel('')).toBe('Code');
    expect(langLabel(undefined)).toBe('Code');
  });
});

describe('format.formatBytes', () => {
  it('formats B/KB/MB/GB', () => {
    expect(formatBytes(512)).toBe('512 B');
    expect(formatBytes(1536)).toBe('2 KB');
    expect(formatBytes(5 * 1048576)).toBe('5.0 MB');
  });
  it('null-safe', () => expect(formatBytes(null)).toBe(''));
});

describe('format.pick', () => {
  it('tries camel, Pascal, snake, Snake', () => {
    expect(pick({ chatId: 1 }, 'chatId')).toBe(1);
    expect(pick({ ChatId: 2 }, 'chatId')).toBe(2);
    expect(pick({ chat_id: 3 }, 'chatId')).toBe(3);
    expect(pick({ Chat_id: 4 }, 'chatId')).toBe(4);
  });
  it('null-safe', () => expect(pick(null, 'x')).toBeUndefined());
});
