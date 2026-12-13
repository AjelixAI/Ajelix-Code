import { describe, it, expect } from 'vitest';
import { readFileSync } from 'node:fs';
import { verbFor, liveVerbFor, targetFor } from './toolVerbs.js';

// The engine's tool names, read from source: the same list the model is offered.
function engineTools() {
  const rust = readFileSync('src-tauri/src/engine_host/tools.rs', 'utf8');
  const fromKind = [...rust.matchAll(/FsKind::\w+ => "([a-z_]+)"/g)].map((m) => m[1]);
  const fromName = [...rust.matchAll(/fn name\(&self\) -> &str \{\s*\n?\s*"([a-z_]+)"/g)].map((m) => m[1]);
  return [...new Set([...fromKind, ...fromName])];
}

// The verb table itself, read from source: an exported lookup would be cleaner
// but the module deliberately exports only the two accessors.
function verbTable() {
  const source = readFileSync('src/utils/toolVerbs.js', 'utf8');
  // Values are plain strings now: the label IS the tool name, so there is no
  // tense triple to parse.
  return new Set(
    [...source.matchAll(/^ {2}([a-z_]+):\s*'[a-z_]+',/gm)].map((match) => match[1]),
  );
}

describe('tool vocabulary coverage', () => {
  /**
   * Every tool the engine offers must have a verb entry. Without one the UI falls
   * back to "Preparing git commit", so a row reads like a debug log. Thirteen
   * tools were in exactly that state after parity work added them to the engine.
   */
  it('has a verb for every tool the engine exposes', () => {
    const verbs = verbTable();
    const missing = engineTools().filter((name) => !verbs.has(name));
    expect(missing, `no UI verb for: ${missing.join(', ')}`).toEqual([]);
  });

  it('renders a real verb while a new tool is running', () => {
    for (const name of ['git_commit', 'apply_patch', 'subagent', 'job_start', 'check_artifacts']) {
      const live = liveVerbFor({ name });
      expect(live.startsWith('Preparing '), `${name} fell back: ${live}`).toBe(false);
    }
  });

  /**
   * The row must name the call the model made. It used to say "Ran ▸ cargo
   * build", which hides which tool executed and misleads anyone reading the
   * transcript to learn the tool vocabulary — `bash` is the tool, "Ran" is not.
   */
  it('shows the tool name itself, not a prose renaming', () => {
    for (const name of ['bash', 'read_file', 'write_file', 'grep', 'job_output', 'subagent']) {
      expect(verbFor({ name, status: 'completed' }), name).toBe(name);
      expect(liveVerbFor({ name }), name).toBe(name);
    }
  });

  it('keeps an MCP name server-qualified and does not prettify an unknown tool', () => {
    // The model addresses MCP tools by server-qualified id; renaming would hide
    // which server answered.
    expect(verbFor({ name: 'context7__resolve-library-id' })).toBe('context7__resolve-library-id');
    // An unrecognised tool shown as-is is identifiable; prose would obscure it.
    expect(verbFor({ name: 'some_new_tool' })).toBe('some_new_tool');
  });
});
