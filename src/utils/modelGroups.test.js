import { describe, expect, it } from 'vitest';
import { groupModelsByProvider, isAjelixModel } from './modelGroups.js';

describe('groupModelsByProvider', () => {
  const sample = [
    { id: 'qwen2.5-coder', displayName: 'Qwen 2.5 Coder', providerName: 'Ollama', official: false },
    { id: 'acme/alpha', displayName: 'Alpha', providerName: 'Acme AI', official: false },
    { id: 'ajelix-amber', displayName: 'Ajelix Amber (LTS)', providerName: 'Ajelix Cloud', official: true },
    { id: 'llama3.3', displayName: 'Llama 3.3', providerName: 'Ollama', official: false },
    { id: 'openrouter/deepseek', displayName: 'DeepSeek', providerName: 'OpenRouter', official: false },
    { id: 'ajelix-fast', displayName: 'Ajelix Fast', providerName: '', official: true },
  ];

  it('always pins Ajelix Cloud first, even before alphabetically earlier providers', () => {
    const groups = groupModelsByProvider(sample);
    expect(groups.map(g => g.provider)).toEqual(['Ajelix Cloud', 'Acme AI', 'Ollama', 'OpenRouter']);
    expect(groups[0].isAjelix).toBe(true);
    expect(groups[0].models.map(m => m.id)).toEqual(['ajelix-amber', 'ajelix-fast']);
    expect(groups[2].models.map(m => m.id)).toEqual(['qwen2.5-coder', 'llama3.3']);
  });

  it('filters by model displayName, model id, and provider name', () => {
    expect(groupModelsByProvider(sample, 'ollama').map(g => g.provider)).toEqual(['Ollama']);
    expect(groupModelsByProvider(sample, 'amber').flatMap(g => g.models.map(m => m.id))).toEqual(['ajelix-amber']);
    expect(groupModelsByProvider(sample, 'deepseek').flatMap(g => g.models.map(m => m.id))).toEqual(['openrouter/deepseek']);
    expect(groupModelsByProvider(sample, 'nonexistent')).toEqual([]);
  });

  it('recognizes Ajelix models by official flag or provider name', () => {
    expect(isAjelixModel({ id: 'x', official: true })).toBe(true);
    expect(isAjelixModel({ id: 'x', providerName: 'Ajelix Cloud' })).toBe(true);
    expect(isAjelixModel({ id: 'x', providerName: 'Ollama' })).toBe(false);
  });
});
