// Paths are displayed to people, and the OS prefixes are not their business.
import { describe, it, expect } from 'vitest';
import { prettyPath, prettyPathParent, pathLeaf } from './paths.js';

describe('prettyPath', () => {
  it('strips the Windows verbatim prefix', () => {
    // Rust's canonicalize() returns this for every resolved path. It reached a
    // user in the Permissions panel and read as corruption.
    expect(prettyPath('\\\\?\\C:\\Users\\alice\\Docs')).toBe('C:/Users/alice/Docs');
  });

  it('abbreviates the home directory', () => {
    expect(prettyPath('C:\\Users\\alice\\Projects\\app', 'C:\\Users\\alice')).toBe('~/Projects/app');
  });

  it('abbreviates home even when the stored path is verbatim', () => {
    expect(prettyPath('\\\\?\\C:\\Users\\alice\\x', '\\\\?\\C:\\Users\\alice')).toBe('~/x');
  });

  it('normalises separators to forward slashes', () => {
    expect(prettyPath('C:\\a\\b\\c')).toBe('C:/a/b/c');
  });

  it('drops trailing separators', () => {
    expect(prettyPath('C:\\a\\b\\')).toBe('C:/a/b');
  });

  it('leaves a path that is not under home alone', () => {
    expect(prettyPath('D:\\data\\x', 'C:\\Users\\alice')).toBe('D:/data/x');
  });

  it('is empty-safe', () => {
    expect(prettyPath('')).toBe('');
    expect(prettyPath(null)).toBe('');
    expect(prettyPath(undefined)).toBe('');
  });
});

describe('prettyPathParent', () => {
  it('drops the last segment, which the row title already names', () => {
    expect(prettyPathParent('C:\\Users\\alice\\Projects\\GameRPG', 'C:\\Users\\alice')).toBe('~/Projects');
  });

  it('returns a single segment unchanged rather than blanking it', () => {
    expect(prettyPathParent('GameRPG')).toBe('GameRPG');
  });
});

describe('pathLeaf', () => {
  it('returns the folder name', () => {
    expect(pathLeaf('\\\\?\\C:\\Users\\alice\\GameRPG')).toBe('GameRPG');
  });

  it('handles trailing separators', () => {
    expect(pathLeaf('C:\\a\\b\\')).toBe('b');
  });
});
