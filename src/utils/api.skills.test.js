// @vitest-environment happy-dom
import { describe, it, expect, beforeEach, afterEach } from 'vitest';
import { api } from './api.js';

let calls;
const skill = {
  id: 'skill-1', name: 'GPU review', description: 'Review GPU design',
  content: '# GPU\nValidate the memory subsystem.', enabled: true,
  createdAt: '', updatedAt: '',
};

beforeEach(() => {
  calls = [];
  window.__TAURI_INTERNALS__ = {
    invoke: async (command, args) => {
      calls.push({ command, args });
      if (command === 'skills_list') return [skill];
      if (command === 'skill_save') return args.skill;
      if (command === 'skill_import_github') {
        return {
          ...skill,
          id: 'gh-1',
          name: args.name,
          description: args.description || '',
          content: '# Imported from GitHub',
        };
      }
      throw new Error(`unexpected command ${command}`);
    },
  };
});

afterEach(() => {
  delete window.__TAURI_INTERNALS__;
});

describe('local skill API', () => {
  it('installs by skillId without dropping the skill content', async () => {
    const response = await api('/api/skills/install', { method: 'POST', body: { skillId: 'skill-1' } });
    const saved = calls.find(call => call.command === 'skill_save');
    expect(saved.args.skill.content).toContain('Validate the memory subsystem');
    expect(saved.args.skill.enabled).toBe(true);
    expect(response.id).toBe('skill-1');
  });

  it('maps manual markdown into persisted skill content', async () => {
    await api('/api/skills/custom/manual', {
      method: 'POST',
      body: { name: 'GPU review', description: 'Review GPU design', markdown: '# GPU\nNew instructions' },
    });
    const saved = calls.find(call => call.command === 'skill_save');
    expect(saved.args.skill.content).toBe('# GPU\nNew instructions');
  });

  it('returns the content shape required by the skill viewer', async () => {
    const response = await api('/api/skills/directory/skill-1/content');
    const data = response;
    expect(data.skillMd).toContain('Validate the memory subsystem');
    expect(data.name).toBe('GPU review');
    expect(data.files).toEqual([]);
  });

  it('imports GitHub skills through skill_import_github instead of saving an empty SKILL.md', async () => {
    const response = await api('/api/skills/custom', {
      method: 'POST',
      body: {
        name: 'invoice-parser',
        description: 'Parse invoices',
        githubUrl: 'https://github.com/acme/skills/tree/main/skills/invoice-parser',
      },
    });
    const imported = calls.find(call => call.command === 'skill_import_github');
    expect(imported).toBeTruthy();
    expect(imported.args).toEqual({
      name: 'invoice-parser',
      description: 'Parse invoices',
      githubUrl: 'https://github.com/acme/skills/tree/main/skills/invoice-parser',
    });
    expect(response.content).toBe('# Imported from GitHub');
  });

  it('preserves existing skill metadata when PUT updates SKILL.md content', async () => {
    await api('/api/skills/directory/skill-1', {
      method: 'PUT',
      body: { content: '# Updated instructions' },
    });
    const saved = calls.find(call => call.command === 'skill_save');
    expect(saved.args.skill.id).toBe('skill-1');
    expect(saved.args.skill.name).toBe('GPU review');
    expect(saved.args.skill.description).toBe('Review GPU design');
    expect(saved.args.skill.enabled).toBe(true);
    expect(saved.args.skill.content).toBe('# Updated instructions');
  });
});
