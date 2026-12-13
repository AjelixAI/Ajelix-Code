// Fails when a binding is used but never imported/declared.
// Vite compiles free variables successfully and fails only when the component
// mounts, so scope analysis runs before every production build.
import { ESLint } from 'eslint';

const eslint = new ESLint({ cwd: process.cwd() });
// Worklets run in AudioWorkletGlobalScope, whose globals (AudioWorkletProcessor,
// registerProcessor) are not the window's — a normal lint pass reports them as
// undefined, though the runtime supplies them. Filter the RESULTS rather than
// the lint target: ESLint errors when a glob pattern matches nothing.
const results = await eslint.lintFiles(['src']);
const hits = [];
for (const file of results) {
  for (const message of file.messages) {
    // AudioWorkletGlobalScope supplies its own globals; a worklet file is not
    // a window script and must not be judged as one.
    const isWorklet = file.filePath.endsWith('.worklet.js');
    if (message.ruleId === 'no-undef' && !isWorklet) {
      hits.push(`${file.filePath.replace(process.cwd() + '/', '')}:${message.line}:${message.column} ${message.message}`);
    }
  }
}
if (hits.length) {
  console.error('\nUndefined bindings (this would ship a runtime ReferenceError):\n');
  for (const hit of hits) console.error('  ' + hit);
  console.error('');
  process.exit(1);
}
console.log('undef check: clean');
