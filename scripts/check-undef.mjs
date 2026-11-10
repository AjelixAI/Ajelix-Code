// Fails when a binding is used but never imported/declared.
// Vite compiles free variables successfully and fails only when the component
// mounts, so scope analysis runs before every production build.
import { ESLint } from 'eslint';

const eslint = new ESLint({ cwd: process.cwd() });
const results = await eslint.lintFiles(['src']);
const hits = [];
for (const file of results) {
  for (const message of file.messages) {
    if (message.ruleId === 'no-undef') {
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
