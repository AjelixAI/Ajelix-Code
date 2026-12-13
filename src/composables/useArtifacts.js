/**
 * useArtifacts — manages client-side virtual artifact preview & saving
 * generated snippets into the active project's workspace.
 */
import { ref } from 'vue';
import { artifactOf } from '../utils/markdown.js';
import { ApiUnauthorized, friendlyError } from '../utils/api.js';

const EXT_MAP = {
  javascript: 'js',
  typescript: 'ts',
  python: 'py',
  sql: 'sql',
  shell: 'sh',
  html: 'html',
  css: 'css',
  json: 'json',
  yaml: 'yaml',
  mermaid: 'mermaid',
};

export function useArtifacts({ previewFile, activeProject, error }) {
  const artifactSaving = ref(false);

  function openArtifact(hash) {
    const a = artifactOf(hash);
    if (!a) return;
    const lang = (a.lang || 'txt').toLowerCase();
    previewFile.value = {
      path: null,
      name: a.title || ('snippet.' + (EXT_MAP[lang] || 'txt')),
      size: new Blob([a.code]).size,
      virtualContent: a.code,
      artifactHash: hash,
      type: EXT_MAP[lang] || undefined,
    };
  }

  async function saveArtifactToWorkspace(hash, fileName = null) {
    const a = artifactOf(hash);
    if (!a || artifactSaving.value) return;
    artifactSaving.value = true;
    try {
      const lang = (a.lang || 'txt').toLowerCase();
      const ext = EXT_MAP[lang] || 'txt';
      const base = (fileName || a.title || 'snippet')
        .replace(/[^\w.-]+/g, '-')
        .replace(/^-+|-+$/g, '')
        .toLowerCase() || 'snippet';
      const finalName = base.includes('.') ? base : `${base}.${ext}`;
      const blob = new Blob([a.code], { type: 'text/plain' });
      const dfd = new FormData();
      dfd.append('path', '');
      dfd.append('file', new File([blob], finalName, { type: 'text/plain' }));
      const scope = activeProject.value?.id ? 'project:' + activeProject.value.id : 'user';
      const r = await fetch(`/api/storage/upload?scope=${encodeURIComponent(scope)}`, {
        method: 'POST',
        body: dfd,
        credentials: 'include',
      });
      if (!r.ok) throw new Error(`HTTP ${r.status}`);
      window.dispatchEvent(new CustomEvent('aj:workspace-changed', { detail: { type: 'upload', name: finalName } }));
      return finalName;
    } catch (e) {
      if (!(e instanceof ApiUnauthorized)) {
        error.value = friendlyError(e, 'Could not save the file to the workspace');
      }
      return null;
    } finally {
      artifactSaving.value = false;
    }
  }

  return {
    artifactSaving,
    openArtifact,
    saveArtifactToWorkspace,
  };
}
