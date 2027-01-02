// Desktop transport compatibility layer.
// Cloud Chat components keep their original API/SSE semantics. Every request is
// served by the local Tauri/Rust host; no HTTP server runs inside the app.

import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';

export class ApiUnauthorized extends Error {
  constructor() { super('Unauthorized — sign in required'); this.status = 401; }
}

export class ApiError extends Error {
  constructor(message, status, data) {
    super(message);
    this.status = status;
    this.data = data;
  }
}

const hasBridge = () => typeof window !== 'undefined' && !!window.__TAURI_INTERNALS__;
export const isDesktopNative = hasBridge;
const command = async (name, args = {}, options = undefined) => {
  if (!hasBridge()) throw new ApiError(`“${name}” requires the Ajelix desktop app.`, 0);
  try { return await (options ? invoke(name, args, options) : invoke(name, args)); }
  catch (error) {
    const message = typeof error === 'string' ? error : error?.message || String(error);
    // Native errors often contain words like "credential" for non-auth
    // failures. Structured 401s and explicit native auth markers are the only
    // auth responses; retry policy lives in api(), not in this dispatcher.
    const status = Number(error?.status ?? error?.Status)
      || (/\b401\b|^not signed in$|^unauthorized after one token refresh$/i.test(message) ? 401 : 500);
    throw new ApiError(message, status, error);
  }
};

const bodyOf = (init) => {
  const body = init?.body;
  if (body == null || body instanceof FormData || body instanceof Blob) return null;
  if (typeof body === 'string') {
    try { return JSON.parse(body); } catch { return body; }
  }
  return body;
};

const response = (data, status = 200) => Promise.resolve(new Response(
  data == null ? null : typeof data === 'string' ? data : JSON.stringify(data),
  { status, headers: { 'Content-Type': 'application/json' },
}));

const textResponse = (text, status = 200, type = 'text/plain; charset=utf-8') => Promise.resolve(
  new Response(text, { status, headers: { 'Content-Type': type } }),
);
const failure = (message, status = 500) => { throw new ApiError(message, status); };
const idOf = (item) => item?.id ?? item?.Id;
const listOf = (value) => Array.isArray(value) ? value : Array.isArray(value?.items) ? value.items : [];
const queryOf = (path) => new URL(path, 'http://desktop.local').searchParams;
const pathOf = (path) => new URL(path, 'http://desktop.local').pathname;

function mapMessage(message) {
  if (!message) return message;
  const { metadata, ...row } = message;
  if (!metadata || typeof metadata !== 'object') return row;
  // AgentMessage metadata preserves the complete engine row (tool calls,
  // checkpoints, model and multipart content) while the UI fields stay compact.
  return { ...row, ...metadata, id: row.id, parentMessageId: row.parentMessageId, createdAt: row.createdAt };
}

function extractLastTurnUsage(updates) {
  if (!Array.isArray(updates) || updates.length === 0) return null;
  for (let i = updates.length - 1; i >= 0; i -= 1) {
    const item = updates[i];
    if (!item || item.event !== 'turn_complete') continue;
    try {
      const data = typeof item.data === 'string' ? JSON.parse(item.data) : item.data;
      const promptTokens = Number(data?.promptTokens ?? data?.prompt_tokens ?? 0);
      if (promptTokens > 0) {
        return {
          promptTokens,
          cachedTokens: Number(data?.cachedTokens ?? data?.cached_tokens ?? 0),
          completionTokens: Number(data?.completionTokens ?? data?.completion_tokens ?? 0),
        };
      }
    } catch { /* skip malformed record */ }
  }
  return null;
}

function mapHistory(history) {
  const chat = history?.chat || history?.Chat || {};
  const messages = (history?.messages || []).map(mapMessage);
  const run = chat.run || history?.run || null;
  const lastTurnUsage = extractLastTurnUsage(history?.updates);
  return { ...chat, messages, run, isActive: run?.state === 'Running', lastTurnUsage };
}

const projectBody = (project) => ({
  ...project,
  id: project.id,
  name: project.name,
  path: project.path,
  createdAt: project.createdAt,
  updatedAt: project.updatedAt,
});
const skillBody = (skill) => ({
  ...skill,
  id: skill.id, name: skill.name, description: skill.description,
  content: skill.content, enabled: skill.enabled,
  // Provenance, when the skill arrived inside a plugin. The panel shows it and
  // uses it to group rows; a hand-written skill has none of these.
  plugin: skill.plugin || null,
  pluginId: skill.pluginId || null,
  pluginVersion: skill.pluginVersion || null,
  license: skill.license || null,
  allowedTools: skill.allowedTools || null,
});
const BUILTIN_AGENT_TOOLS = [
  { token: 'bash', name: 'bash', category: 'built-in', description: 'Run shell commands inside the project workspace.' },
  { token: 'read_file', name: 'read_file', category: 'built-in', description: 'Read a workspace file with line numbers and optional offset/limit pagination (also reads images and PDFs).' },
  { token: 'write_file', name: 'write_file', category: 'built-in', description: 'Create or replace a workspace file.' },
  { token: 'edit_file', name: 'edit_file', category: 'built-in', description: 'Make targeted edits to a workspace file.' },
  { token: 'glob', name: 'glob', category: 'built-in', description: 'Find files by glob pattern.' },
  { token: 'grep', name: 'grep', category: 'built-in', description: 'Search file contents with regular expressions, case-insensitive matching, and include glob filters.' },
  { token: 'todo_write', name: 'todo_write', category: 'built-in', description: 'Maintain the task list for this chat.' },
  { token: 'question', name: 'question', category: 'built-in', description: 'Ask structured questions when the answer changes the implementation.' },
  {
    token: 'generate_image',
    name: 'generate_image',
    category: 'capability',
    cloudOnly: true,
    description: 'Generate an image from a text description. Use when the user asks to create, draw, design, or visualize something (illustrations, logos, posters, scenes, concept art). Write a detailed visual prompt: subject, action, style (photorealistic, watercolor, flat vector…), composition, lighting, mood. The generated image is saved to the project workspace and shown to the user inline. To refine an image, call again with an adjusted prompt describing what to keep and what to change.',
  },
  {
    token: 'memory',
    name: 'memory',
    category: 'capability',
    description: 'Save a durable fact across chats. Two stores: target="project" for per-project notes (file layout, conventions, fixes, env quirks); target="user" for the cross-project profile (name, preferences, communication style). Actions: add (append), replace (old_text = short unique substring of the entry; content = new full text), remove (old_text = short unique substring). Char-budget enforced; replace or remove an existing entry if full. One fact per entry.',
  },
  {
    token: 'web_fetch',
    name: 'web_fetch',
    category: 'capability',
    description: 'Fetch a public http(s) web page, documentation URL, raw file, or JSON endpoint directly and return its readable text. Works locally for all providers (including BYOK and local models). Blocks private/local network addresses for safety.',
  },
  {
    token: 'web_search',
    name: 'web_search',
    category: 'capability',
    cloudOnly: true,
    description: "Search the web for current information, docs, or links by query (Ajelix Cloud). To read a specific known URL directly, use `web_fetch`.",
  },
  { token: 'recall', name: 'recall', category: 'capability', description: 'Recall exact archived conversation content after context compaction.' },
  // Delegation and background work. These were registered in the engine but
  // absent from BOTH this catalog and DEFAULT_AGENT_TOOLS, so they could not be
  // selected here and were filtered out everywhere else — which is why
  // "subagents stopped working" with no visible cause.
  { token: 'subagent', name: 'subagent', category: 'built-in', description: 'Delegate ONE self-contained task to a subagent with fresh context (blocking by default, or pass run_in_background: true to keep working while it runs and receive its result automatically).' },
  { token: 'job', name: 'job', category: 'built-in', description: 'Manage background processes: start long-running servers/daemons, wait for running jobs (with idle/hang detection), read log slices, list active jobs, or kill a job tree.' },
  { token: 'apply_patch', name: 'apply_patch', category: 'built-in', description: 'Apply a unified diff to the workspace as one operation.' },
  { token: 'git_commit', name: 'git_commit', category: 'built-in', description: 'Commit the working tree with a message, optionally on a new branch.' },
  { token: 'git_review', name: 'git_review', category: 'built-in', description: 'Review the working-tree diff before committing.' },
  { token: 'skill', name: 'skill', category: 'capability', description: 'Load instructions from an installed local skill.' },
  { token: 'playbook', name: 'playbook', category: 'capability', description: 'Load and follow a reusable local engineering playbook.' },
];
/**
 * Tools an agent gets when its own list is unset.
 *
 * Keep this equal to the tools the engine registers. A new tool that is not
 * added here is dead weight.
 */
const DEFAULT_AGENT_TOOLS = [
  // filesystem and shell
  'bash', 'read_file', 'write_file', 'edit_file', 'glob', 'grep', 'apply_patch',
  // work management
  'todo_write', 'question', 'recall',
  // delegation and background work
  'subagent', 'job',
  // version control
  'git_commit', 'git_review',
  // context and capabilities
  'skill', 'playbook', 'generate_image', 'memory', 'web_fetch', 'web_search',
];
const unique = values => [...new Set(values)];
const mcpIdsFromTools = (tools, fallback = []) => {
  if (!Array.isArray(tools)) return fallback;
  return unique(tools
    .filter(token => typeof token === 'string' && token.startsWith('mcp:'))
    .map(token => token.slice(4))
    .filter(Boolean));
};
const agentBody = (agent) => {
  const tools = Array.isArray(agent.tools) ? agent.tools : DEFAULT_AGENT_TOOLS;
  const mcpIds = Array.isArray(agent.mcpIds) ? agent.mcpIds : [];
  return {
    ...agent,
    key: agent.id,
    name: agent.name,
    displayName: agent.name,
    description: agent.description,
    defaultModel: agent.model,
    temperature: typeof agent.temperature === 'number' ? agent.temperature : null,
    topP: typeof agent.topP === 'number' ? agent.topP : null,
    systemPromptAppend: agent.instructions,
    promptMode: agent.promptMode || 'append',
    enabled: agent.enabled !== false,
    tools: unique([...tools, ...mcpIds.map(id => `mcp:${id}`)]),
    disabledTools: Array.isArray(agent.disabledTools) ? agent.disabledTools : [],
  };
};

function nativeAgent(body, id, existing = null) {
  const tools = Array.isArray(body.tools)
    ? unique(body.tools)
    : (Array.isArray(existing?.tools) ? existing.tools : null);
  return {
    id: id || body.id || existing?.id || '',
    name: body.name || body.displayName || existing?.name || '',
    description: body.description ?? existing?.description ?? '',
    instructions: body.instructions ?? body.systemPromptAppend ?? existing?.instructions ?? '',
    promptMode: (body.promptMode ?? existing?.promptMode) === 'custom' ? 'custom' : 'append',
    model: body.model ?? existing?.model ?? null,
    temperature: body.temperature === null
      ? null
      : (typeof body.temperature === 'number' ? body.temperature : (existing?.temperature ?? null)),
    topP: body.topP === null
      ? null
      : (typeof body.topP === 'number' ? body.topP : (existing?.topP ?? null)),
    tools,
    // Opt-out list. Absence means enabled, so this is the ONLY thing that
    // decides which tools an agent cannot call. It was being dropped here,
    // which left every tool on regardless of what the editor showed.
    disabledTools: Array.isArray(body.disabledTools)
      ? unique(body.disabledTools.map(t => String(t).toLowerCase()))
      : (existing?.disabledTools || []),
    enabled: body.enabled !== false,
    skillIds: Array.isArray(body.skillIds) ? unique(body.skillIds) : (existing?.skillIds || []),
    // Plugins this agent may use. Selecting one grants every skill it ships,
    // resolved at run time — never copied into skillIds, which would go stale
    // the moment the bundle updates.
    pluginIds: Array.isArray(body.pluginIds) ? unique(body.pluginIds) : (existing?.pluginIds || []),
    mcpIds: Array.isArray(body.mcpIds)
      ? unique(body.mcpIds)
      : mcpIdsFromTools(tools, existing?.mcpIds || []),
    playbookIds: Array.isArray(body.playbookIds) ? unique(body.playbookIds) : (existing?.playbookIds || []),
    createdAt: existing?.createdAt || '',
    updatedAt: existing?.updatedAt || '',
  };
}

const generalAgent = () => agentBody({
  id: 'general-agent', name: 'General agent', description: 'Local software engineering agent',
  instructions: '', model: null, skillIds: [], mcpIds: [], playbookIds: [],
});

function mcpBody(server) {
  const isStdio = server.transport === 'stdio' || (!server.url && Boolean(server.command));
  return {
    id: server.id,
    name: server.name,
    transport: isStdio ? 'stdio' : 'streamable-http',
    url: isStdio ? '' : (server.url || ''),
    command: isStdio ? (server.command || '') : '',
    args: Array.isArray(server.args) ? server.args : [],
    env: server.env && typeof server.env === 'object' ? server.env : {},
    cwd: server.cwd || '',
    hasBearer: Boolean(server.headers?.Authorization || Object.keys(server.headers || {}).length || Object.keys(server.env || {}).length),
    tools: server.tools || [],
    toolsCheckedAt: server.toolsCheckedAt || null,
  };
}

function mcpManifest(body) {
  const explicitStdio = body.transport === 'stdio';
  const rawUrl = (body.url || '').trim();
  const rawCommand = (body.command || '').trim();
  const http = !explicitStdio && /^https?:\/\//i.test(rawUrl);
  const rawEnv = body.env && typeof body.env === 'object' ? body.env : {};
  const envRefs = {};
  for (const [k, v] of Object.entries(rawEnv)) {
    if (v && typeof v === 'object' && typeof v.secretRef === 'string') {
      envRefs[k] = { secretRef: v.secretRef };
    }
  }
  const cwd = typeof body.cwd === 'string' && body.cwd.trim() ? body.cwd.trim() : null;
  return {
    id: body.id || crypto.randomUUID(),
    name: body.name || rawUrl || rawCommand,
    transport: http ? 'streamable-http' : 'stdio',
    command: http ? null : (rawCommand || rawUrl),
    args: http ? [] : (Array.isArray(body.args) ? body.args : []),
    env: http ? {} : envRefs,
    cwd: http ? null : cwd,
    url: http ? rawUrl : null,
    headers: http
      ? (body.bearer ? { Authorization: { secretRef: body.secretRef || `mcp/${body.id || 'server'}/bearer` } } : (body.headers || {}))
      : {},
    tools: body.tools || [],
    toolsCheckedAt: body.toolsCheckedAt || null,
    createdAt: body.createdAt || '',
    updatedAt: body.updatedAt || '',
    extra: body.extra || {},
  };
}

function extractPlainEnvValues(body) {
  if (!body?.env || typeof body.env !== 'object') return undefined;
  const out = {};
  for (const [k, v] of Object.entries(body.env)) {
    if (typeof v === 'string') out[k] = v;
  }
  return Object.keys(out).length ? out : undefined;
}

function mcpTestBody(body, manifests) {
  if (body.transport === 'stdio' || body.command) {
    return mcpManifest(body);
  }
  if (body.id) {
    const existing = manifests.find(server => server.id === body.id);
    if (existing) return existing;
  }
  return mcpManifest(body);
}

function prompts() {
  try { return JSON.parse(localStorage.getItem('aj.prompts') || '[]'); } catch { return []; }
}
function savePrompts(items) { localStorage.setItem('aj.prompts', JSON.stringify(items)); }

function fileBody(entry) {
  return {
    name: entry.name, path: entry.path, size: entry.size || 0,
    lastModified: entry.lastModified || null,
  };
}

const UPLOAD_CHUNK_BYTES = 4 * 1024 * 1024;

async function uploadFiles(form, projectId, onProgress, onServerProgress) {
  if (!(form instanceof FormData)) failure('A multipart upload is required', 400);
  const files = form.getAll('file').filter(file => file instanceof File);
  const targetDirs = form.getAll('filePath');
  for (const directory of new Set(form.getAll('dirs').filter(Boolean))) {
    await command('fs_mkdir', { projectId, path: directory });
  }
  const uploaded = [];
  const totalBytes = files.reduce((sum, file) => sum + file.size, 0);
  let sentBytes = 0;
  for (const [index, file] of files.entries()) {
    const targetDir = String(targetDirs[index] ?? form.get('path') ?? '').replace(/^\/+|\/+$/g, '');
    const name = file.name.split(/[\\/]/).pop();
    const path = targetDir ? `${targetDir}/${name}` : name;
    const uploadId = crypto.randomUUID().replace(/-/g, '');
    let fileSent = 0;
    try {
      if (file.size === 0) {
        await command('fs_upload_chunk', new Uint8Array(0), {
          headers: { 'x-project-id': projectId, 'x-upload-id': uploadId, 'x-reset': '1' },
        });
        onProgress?.(sentBytes);
      } else {
        for (let offset = 0; offset < file.size; offset += UPLOAD_CHUNK_BYTES) {
          const slice = file.slice(offset, Math.min(file.size, offset + UPLOAD_CHUNK_BYTES));
          const buf = await slice.arrayBuffer();
          await command('fs_upload_chunk', new Uint8Array(buf), {
            headers: {
              'x-project-id': projectId,
              'x-upload-id': uploadId,
              'x-reset': offset === 0 ? '1' : '0',
            },
          });
          fileSent += buf.byteLength;
          onProgress?.(Math.min(totalBytes, sentBytes + fileSent));
        }
      }
      await command('fs_upload_finish', { projectId, uploadId, path });
    } catch (err) {
      await command('fs_upload_abort', { projectId, uploadId }).catch(() => {});
      throw err;
    }
    uploaded.push(path);
    sentBytes = Math.min(totalBytes, sentBytes + file.size);
    onServerProgress?.(uploaded.length, files.length);
  }
  return { uploaded, failed: [], total: files.length, done: true };
}

/** Native OS file picker (returns full disk paths; never reads bytes into JS). */
export async function pickNativeFiles({ multiple = true, title = 'Choose files' } = {}) {
  const { open } = await import('@tauri-apps/plugin-dialog');
  const picked = await open({ directory: false, multiple, title });
  if (!picked) return [];
  return Array.isArray(picked) ? picked.filter(Boolean) : [picked];
}

/** Native OS folder picker (returns full disk paths; never reads bytes into JS). */
export async function pickNativeFolder({ multiple = false, title = 'Choose a folder' } = {}) {
  const { open } = await import('@tauri-apps/plugin-dialog');
  const picked = await open({ directory: true, multiple, title });
  if (!picked) return [];
  return Array.isArray(picked) ? picked.filter(Boolean) : [picked];
}

/**
 * Copy external OS files or folders directly into the active project on disk
 * via Rust `fs_import_paths` — zero JS memory, handles multi-hundred-MB videos
 * and deep folders natively.
 */
export async function importNativePaths(paths, targetDir = '', projectId = null) {
  const list = Array.isArray(paths) ? paths.filter(p => typeof p === 'string' && p.trim()) : [];
  if (!list.length) return { entries: [], projectId };
  let pid = projectId;
  if (!pid) {
    const project = (await command('app_bootstrap')).activeProject;
    if (!project?.id) failure(NO_PROJECT, 400);
    pid = project.id;
  }
  const cleanDir = String(targetDir || '').replace(/^\/+|\/+$/g, '');
  const entries = await command('fs_import_paths', {
    projectId: pid,
    targetDir: cleanDir,
    sourcePaths: list,
  });
  return { entries: Array.isArray(entries) ? entries : [], projectId: pid };
}

const IMAGE_MIME_BY_EXT = {
  png: 'image/png',
  jpg: 'image/jpeg',
  jpeg: 'image/jpeg',
  webp: 'image/webp',
  gif: 'image/gif',
};

/**
 * Read a bounded external image (≤ 12 MiB) via raw IPC binary response and wrap
 * it as a browser `File` so the composer's existing compression + vision base64
 * pipeline handles native drops and native file picks identically to web files.
 */
export async function readExternalImageFile(sourcePath) {
  const raw = await command('fs_read_external_image', { sourcePath });
  const bytes = raw instanceof ArrayBuffer
    ? new Uint8Array(raw)
    : raw instanceof Uint8Array
      ? raw
      : Array.isArray(raw)
        ? new Uint8Array(raw)
        : new Uint8Array(0);
  const name = String(sourcePath || '').split(/[\\/]/).pop() || 'image.png';
  const ext = name.includes('.') ? name.split('.').pop().toLowerCase() : '';
  const type = IMAGE_MIME_BY_EXT[ext] || 'image/png';
  return new File([bytes], name, { type });
}

/**
 * A project IS a folder the user picked. Nothing here invents one: a caller
 * that needs a project and has none must surface that, not silently create a
 * folder under Documents.
 */
/** Live subagents for the sidebar. Empty when the app is not the desktop shell. */
export async function liveAgents() {
  if (!hasBridge()) return [];
  try {
    return await invoke('live_agents');
  } catch {
    return [];
  }
}

/**
 * Pick a plugin folder. Separate title from `chooseProjectFolder` because the
 * two pickers mean different things: one opens a workspace, the other imports
 * a bundle into it.
 */
export async function choosePluginFolder() {
  const { open } = await import('@tauri-apps/plugin-dialog');
  const picked = await open({
    directory: true,
    multiple: false,
    title: 'Choose a plugin folder',
  });
  return typeof picked === 'string' && picked ? picked : null;
}

export async function chooseProjectFolder() {
  const { open } = await import('@tauri-apps/plugin-dialog');
  const picked = await open({
    directory: true,
    multiple: false,
    title: 'Choose a project folder',
  });
  return typeof picked === 'string' && picked ? picked : null;
}

const NO_PROJECT = 'Choose a project folder first — AjelixCode works inside the folder you pick.';

async function previewAgent(agentId, body) {
  const boot = await command('app_bootstrap');
  const project = boot.activeProject;
  if (!project) failure(NO_PROJECT, 400);
  const chat = await command('chat_create', { projectId: project.id, agentId: agentId || null });
  const accepted = await command('send_message', { request: {
    chatId: chat.id, content: body.message || body.prompt || body.input || 'Introduce this agent briefly.',
    agentId, model: body.model, clientRequestId: crypto.randomUUID(),
  } });
  return { chatId: chat.id, runId: accepted.runId };
}

async function dispatch(path, init = {}) {
  const method = (init.method || 'GET').toUpperCase();
  const pathname = pathOf(path);
  const query = queryOf(path);
  const body = bodyOf(init) || {};
  const boot = () => command('app_bootstrap');
  const activeProject = async () => {
    const project = (await boot()).activeProject;
    if (!project) failure(NO_PROJECT, 400);
    return project;
  };

  // Account and model access.
  if (pathname === '/api/me' && method === 'GET') {
    const auth = await command('auth_status');
    return response({
      authenticated: auth.signedIn,
      id: auth.account?.subject || 'local',
      email: auth.account?.email,
      displayName: auth.account?.name || auth.account?.email || 'Local account',
      activeOrg: auth.account?.org,
      orgs: auth.account?.org ? [{ id: auth.account.org, name: auth.account.org }] : [],
      role: 'user',
      currentWorkspaceId: 'local',
    });
  }
  if (pathname === '/api/auth/logout') { await command('auth_sign_out'); return response(null, 204); }
  if (pathname === '/api/auth/orgs') {
    const auth = await command('auth_status');
    return response(auth.account?.org ? [{ id: auth.account.org, name: auth.account.org, isEnabled: true }] : []);
  }
  if (pathname === '/api/auth/switch-org') return response({ ok: true });
  if (pathname === '/api/auth/switch-workspace') return response({ ok: true });
  if (pathname === '/api/llm/providers') return response([{ id: 'ajelix', displayName: 'Ajelix Cloud' }]);
  if (pathname === '/api/llm/official') {
    const models = await command('models_list');
    return response(models.map(model => ({ modelId: model.id, displayName: model.name || model.id, providerName: model.ownedBy || 'Ajelix Cloud', enabled: true, official: !String(model.id || '').includes('::'), effortSwitchable: true, category: model.category ?? null, contextWindow: model.contextWindow ?? null, maxOutputTokens: model.maxOutputTokens ?? null })));
  }
  if (pathname.startsWith('/api/llm/providers/') && pathname.endsWith('/models')) {
    const models = await command('models_list');
    return response(models.map(model => ({ modelId: model.id, displayName: model.name || model.id, providerName: model.ownedBy || 'Ajelix Cloud', effortSwitchable: true, category: model.category ?? null, contextWindow: model.contextWindow ?? null, maxOutputTokens: model.maxOutputTokens ?? null })));
  }

  // Projects. A project is a folder the user picked — the request must carry
  // that path; nothing here derives one from the project's name.
  if (pathname === '/api/projects' && method === 'GET') return response((await boot()).projects.map(projectBody));
  if (pathname === '/api/projects' && method === 'POST') {
    const path = typeof body.path === 'string' ? body.path.trim() : '';
    if (!path) failure(NO_PROJECT, 400);
    // `project_create` creates the folder when missing and adopts it when it
    // already exists, so "new folder" and "existing project" are one path.
    const created = await command('project_create', { path, name: body.name || null });
    const updated = await command('project_update', { project: { ...created, ...body, id: created.id, path: created.path } });
    return response(projectBody(updated));
  }
  if (pathname === '/api/projects/open' && method === 'POST') {
    if (!body.path) failure(NO_PROJECT, 400);
    return response(projectBody(await command('project_open_folder', { path: body.path })));
  }
  const projectMatch = pathname.match(/^\/api\/projects\/([^/]+)(?:\/(chats|icon|reveal))?$/);
  if (projectMatch) {
    const id = decodeURIComponent(projectMatch[1]);
    const area = projectMatch[2];
    if (area === 'chats') {
      if (method === 'GET') return response(await command('chat_list', { projectId: id, query: query.get('q') || undefined }));
      if (method === 'POST') {
        const chat = await command('chat_create', { projectId: id, agentId: body.agentId || null });
        if (body.topic && body.topic !== chat.topic) await command('chat_rename', { chatId: chat.id, topic: body.topic });
        return response(chat);
      }
    }
    const existing = (await boot()).projects.find(project => project.id === id);
    if (!existing) failure('Project not found', 404);
      // Reveal a workspace entry in the OS file manager. Scoped in Rust to the
    // project root, so a crafted path cannot open anything outside it.
    if (area === 'reveal' && method === 'POST') {
      await command('project_reveal_path', { projectId: id, path: body.path || null });
      return response(null, 204);
    }
  if (area === 'icon') {
      const patch = { ...existing };
      if (method === 'DELETE') delete patch.iconDataUrl;
      if (method === 'PUT') {
        if (!(init.body instanceof Blob)) failure('A PNG icon is required', 400);
        if (init.body.size > 64 * 1024) failure('Project icons must not exceed 64 KB', 400);
        const bytes = new Uint8Array(await init.body.arrayBuffer());
        let binary = '';
        for (const byte of bytes) binary += String.fromCharCode(byte);
        patch.iconDataUrl = `data:${init.body.type || 'image/png'};base64,${btoa(binary)}`;
      }
      const updated = await command('project_update', { project: patch });
      return response({ ...projectBody(updated), version: updated.updatedAt });
    }
    if (method === 'PUT') return response(projectBody(await command('project_update', { project: { ...existing, ...body, id } })));
    if (method === 'DELETE') { await command('project_delete', { id }); return response(null, 204); }
    return response(projectBody(existing));
  }
  // Workspaces are INSTRUCTION scopes (agents, skills, playbooks, knowledge,
  // workspace instructions) — not folders and not billing. One exists today;
  // the route is backed by the native record rather than localStorage so the
  // name and instructions survive a restart.
  if (pathname === '/api/workspaces') {
    if (method === 'GET') {
      const workspace = await command('workspace_get');
      return response([{
        id: workspace.id, name: workspace.name, instructions: workspace.instructions || '',
        isDefault: true, isPrivate: true, myAction: 'manage',
      }]);
    }
    if (method === 'POST') {
      failure('This build has a single workspace — rename it instead.', 400);
    }
  }
  const workspaceMatch = pathname.match(/^\/api\/workspaces\/([^/]+)$/);
  if (workspaceMatch) {
    const current = await command('workspace_get');
    if (method === 'PUT') {
      const saved = await command('workspace_save', {
        workspace: { ...current, name: body.name ?? current.name, instructions: body.instructions ?? current.instructions },
      });
      return response({ id: saved.id, name: saved.name, instructions: saved.instructions || '', isDefault: true, isPrivate: true, myAction: 'manage' });
    }
    if (method === 'DELETE') failure('The workspace cannot be deleted.', 400);
  }

  if (pathname === '/api/export/markdown' && method === 'POST') {
    const savedPath = await command('save_markdown_dialog', {
      defaultName: body?.filename || 'chat.md',
      content: typeof body?.content === 'string' ? body.content : '',
    });
    return response({ savedPath: savedPath || null, cancelled: !savedPath });
  }

  // Chats and run operations.
  if (pathname === '/api/bootstrap') return response(await command('app_bootstrap'));
  // Sidebar tree: every session across every project, one call.
  if (pathname === '/api/chats/all') {
    return response(await command('chats_list_all', { query: query.get('q') || undefined }));
  }
  const chatMatch = pathname.match(/^\/api\/chats\/([^/]+)(?:\/(topic|star|todos|checkpoints|rewind))?$/);
  if (chatMatch) {
    const id = decodeURIComponent(chatMatch[1]);
    const area = chatMatch[2];
    if (area === 'checkpoints' && method === 'GET') {
      return response(await command('chat_checkpoints', { chatId: id }));
    }
    if (area === 'rewind' && method === 'POST') {
      return response(await command('chat_rewind', { chatId: id, turnId: body.turnId }));
    }
    // A bare GET on /todos returns just the tasks. Without this it fell into
    // the history branch below and shipped the whole chat to read a list.
    if (area === 'todos' && method === 'GET') {
      return response(await command('tasks_list', { chatId: id }));
    }
    if (method === 'GET') {
      if (query.get('all') === '1') {
        const history = await command('chat_get_export', { chatId: id });
        return response({ ...mapHistory(history), hasMore: false });
      }
      const [history, todos] = await Promise.all([
        command('chat_get', { chatId: id }),
        command('tasks_list', { chatId: id }),
      ]);
      const limit = Math.min(Math.max(Number(query.get('limit')) || 200, 1), 200);
      const before = query.has('before') ? Date.parse(query.get('before')) : null;
      const candidates = before == null
        ? history.messages
        : history.messages.filter(message => Date.parse(message.createdAt) < before);
      const hasMore = candidates.length > limit;
      history.messages = candidates.slice(-limit);
      return response({ ...mapHistory(history), todos, hasMore });
    }
    if (area === 'topic') return response(await command('chat_rename', { chatId: id, topic: body.topic }));
    if (area === 'star') return response(await command('chat_star', { chatId: id, starred: body.starred }));
    if (area === 'todos') { await command('todos_set', { chatId: id, todos: body.todos || [] }); return response(body.todos || []); }
    if (method === 'DELETE') { await command('chat_delete', { chatId: id }); return response(null, 204); }
  }
  const runMatch = pathname.match(/^\/api\/agent\/([^/]+)\/(messages|cancel|stream|steer)$/);
  if (runMatch) {
    const agent = decodeURIComponent(runMatch[1]);
    const action = runMatch[2];
    if (action === 'messages' && method === 'POST') {
      // A declared steer only signals the active run. It must not create a
      // chat, upload files, resolve models, consume allowance, or persist text.
      if (body.steer === true) {
        if (!body.chatId) failure('A steer requires an active chat', 400);
        try {
          await command('steer_run', { chatId: body.chatId, content: body.content });
          return response({ chatId: body.chatId, status: 'steered' }, 202);
        } catch (e) {
          // The run ended between the UI decision and the signal. Fall through
          // to the ordinary send path so the queued instruction is not lost.
          if (!e?.message?.includes('no running task')) throw e;
        }
      }
      const project = await activeProject();
      let chatId = body.chatId;
      if (!chatId) {
        const chat = await command('chat_create', { projectId: project.id, agentId: agent === 'general-agent' ? null : agent });
        chatId = chat.id;
      }
      return response(await command('send_message', { request: {
        chatId, content: body.content, agentId: agent === 'general-agent' ? null : agent,
        model: body.model, parentMessageId: body.parentMessageId, version: body.version,
        clientRequestId: body.clientRequestId || crypto.randomUUID(), reasoningEffort: body.reasoningEffort,
        mode: body.mode || null,
        steerAfter: body.steerAfter === true,
        files: body.files || [],
      } }));
    }
    if (action === 'cancel') { await command('cancel_run', { chatId: agent }); return response(null, 204); }
    if (action === 'steer' && method === 'PUT') {
      const pending = body.pending === true;
      await command('steer_sync', { chatId: agent, pending });
      return response({ pending });
    }
  }
  if (pathname === '/api/agent/tool-result') {
    await command('submit_tool_result', { request: body });
    return response({ ok: true });
  }
  if (pathname === '/api/agent/preview' || pathname === '/api/agent-definitions/preview') {
    return response(await previewAgent(body.agentId || body.key || null, body));
  }

  // Agent definitions and the local agent builder.
  if (pathname === '/api/agent-definitions/me' && method === 'GET') {
    const agents = (await command('agents_list')).map(agentBody);
    if (!agents.some(agent => agent.key === 'general-agent') && agents.length === 0) agents.unshift(generalAgent());
    return response(agents);
  }
  if (pathname === '/api/agent-definitions/tools') {
    const tools = BUILTIN_AGENT_TOOLS.map(tool => ({ ...tool }));
    for (const server of await command('mcp_list')) {
      const discovered = Array.isArray(server.tools) ? server.tools.length : 0;
      tools.push({
        token: `mcp:${server.id}`,
        name: `mcp:${server.id}`,
        displayName: server.name,
        category: 'mcp',
        description: discovered
          ? `${server.name} · ${discovered} discovered tools`
          : `${server.name} · all tools from this MCP server`,
      });
    }
    return response({ tools });
  }
  if (pathname === '/api/agent-definitions/guardrails') return response([]);
  if (pathname === '/api/agent-definitions/engines') return response([{ key: 'ajelix-agent', name: 'Ajelix Agent (Rust)' }]);
  if (pathname === '/api/agent-definitions/official') return response([generalAgent()]);
  if (pathname === '/api/agent-definitions/import' && method === 'POST') return response(agentBody(await command('agent_save', { agent: nativeAgent(body.agent || body) })));
  if (pathname === '/api/agent-definitions/official/general-agent/use' && method === 'POST') return response(generalAgent());
  const agentMatch = pathname.match(/^\/api\/agent-definitions\/me\/([^/]+)(?:\/(tools|clone|export))?$/);
  if (agentMatch) {
    const id = decodeURIComponent(agentMatch[1]);
    const area = agentMatch[2];
    const agents = await command('agents_list');
    const agent = agents.find(item => item.id === id);
    if (area === 'tools' && method === 'PATCH') {
      const current = agent || { id, name: id, description: '', instructions: '', skillIds: [], mcpIds: [], playbookIds: [] };
      const tokens = new Set(Array.isArray(current.tools) ? current.tools : DEFAULT_AGENT_TOOLS);
      if (body.attach) tokens.add(body.token); else tokens.delete(body.token);
      const saved = await command('agent_save', { agent: nativeAgent({ ...current, tools: [...tokens] }, id, current) });
      return response({ tools: saved.tools || [] });
    }
    if (area === 'clone' && method === 'POST') {
      const source = agent || { id, name: id, description: '', instructions: '', skillIds: [], mcpIds: [], playbookIds: [] };
      const clone = nativeAgent({ ...source, name: `${source.name || id} copy` }, crypto.randomUUID());
      return response(agentBody(await command('agent_save', { agent: clone })));
    }
    if (area === 'export' && agent) return response(agent);
    if (method === 'PUT') return response(agentBody(await command('agent_save', { agent: nativeAgent(body, id, agent) })));
    if (method === 'DELETE') { await command('agent_delete', { id }); return response(null, 204); }
    if (agent) return response(agentBody(agent));
  }

  // Skills.
  if (pathname === '/api/skills/directory' || pathname === '/api/skills/installed' || pathname === '/api/skills/featured') {
    let skills = await command('skills_list');
    if (pathname.endsWith('/installed')) skills = skills.filter(skill => skill.enabled);
    if (pathname.endsWith('/featured')) skills = skills.filter(skill => skill.featured);
    const items = skills.map(skillBody);
    // The panel gates its Delete button on `canManage`. This build has ONE local
    // workspace and the user owns it, but the flag was never returned — so the
    // button never rendered and a skill could not be deleted at all.
    if (pathname.endsWith('/directory')) return response({ items, canManage: true });
    return response(items);
  }
  // Plugins: packaging for one or more Agent Skills.
  // Attach resolved skill metadata (`skills: [{ id, name, description }]`) so
  // the panel renders human-readable skill names instead of raw storage UUIDs.
  const enrichPlugins = async (list) => {
    const items = Array.isArray(list) ? list : [];
    if (!items.length) return items;
    const skills = await command('skills_list').catch(() => []);
    const byId = new Map((Array.isArray(skills) ? skills : []).map(s => [s.id, skillBody(s)]));
    return items.map(plugin => ({
      ...plugin,
      skills: (plugin.skillIds || []).map(id => {
        const s = byId.get(id);
        return s
          ? { id: s.id, name: s.name, description: s.description || '' }
          : { id, name: id, description: '' };
      }),
    }));
  };
  if (pathname === '/api/plugins' && method === 'GET') {
    return response(await enrichPlugins(await command('plugins_list')));
  }
  if (pathname === '/api/plugins/inspect' && method === 'POST') {
    const path = typeof body.path === 'string' ? body.path.trim() : '';
    if (!path) failure('A plugin folder path is required', 400);
    return response(await command('plugin_inspect', { path }));
  }
  if (pathname.startsWith('/api/plugins/') && pathname.endsWith('/enabled') && method === 'PUT') {
    const id = decodeURIComponent(pathname.slice('/api/plugins/'.length, -'/enabled'.length));
    const updated = await command('plugin_set_enabled', { id, enabled: body.enabled === true });
    const [enriched] = await enrichPlugins([updated]);
    return response(enriched);
  }
  if (pathname === '/api/plugins/catalog' && method === 'GET') {
    return response(await command('plugin_catalog'));
  }
  if (pathname === '/api/plugins/catalog/install' && method === 'POST') {
    const name = typeof body.name === 'string' ? body.name.trim() : '';
    if (!name) failure('A plugin name is required', 400);
    const installed = await command('plugin_install_from_catalog', { name });
    const [enriched] = await enrichPlugins([installed]);
    return response(enriched);
  }
  if (pathname === '/api/plugins/install' && method === 'POST') {
    const path = typeof body.path === 'string' ? body.path.trim() : '';
    if (!path) failure('A plugin folder path is required', 400);
    const installed = await command('plugin_install', { path });
    const [enriched] = await enrichPlugins([installed]);
    return response(enriched);
  }
  if (pathname.startsWith('/api/plugins/') && method === 'DELETE') {
    const id = decodeURIComponent(pathname.slice('/api/plugins/'.length));
    await command('plugin_uninstall', { id });
    return response(null, 204);
  }

  if (pathname === '/api/skills/categories') return response([...new Set((await command('skills_list')).map(skill => skill.category).filter(Boolean))]);
  if (pathname === '/api/skills/custom' || pathname === '/api/skills/custom/manual') {
    const input = body.skill || body;
    // GitHub import must actually download SKILL.md (and supporting text files)
    // from GitHub in Rust. Passing `{ githubUrl }` straight to `skill_save` used
    // to write an empty 0-byte `SKILL.md` and silently discard the URL.
    if (pathname === '/api/skills/custom' && typeof input.githubUrl === 'string' && input.githubUrl.trim()) {
      return response(skillBody(await command('skill_import_github', {
        name: String(input.name || '').trim().toLowerCase(),
        description: input.description || null,
        githubUrl: input.githubUrl.trim(),
      })));
    }
    return response(skillBody(await command('skill_save', { skill: {
      ...input,
      content: input.content ?? input.markdown ?? '',
    } })));
  }
  // Skill import from a .zip. The renderer reads the file and sends its bytes;
  // Rust unzips and saves, because the archive must be parsed where it can be
  // written to the workspace.
  if (pathname === '/api/skills/custom/zip' && method === 'POST') {
    const name = String(body.name || '').trim().toLowerCase();
    if (!name) failure('A skill name is required', 400);
    if (!Array.isArray(body.bytes) || body.bytes.length === 0) failure('A .zip file is required', 400);
    return response(skillBody(await command('skill_import_zip', {
      name,
      description: body.description || null,
      bytes: body.bytes,
    })));
  }
  if (pathname === '/api/skills/install') {
    const requested = body.skill || body;
    const id = requested.skillId || requested.id;
    const skill = (await command('skills_list')).find(item =>
      item.id === id || item.name.toLowerCase() === String(requested.name || '').toLowerCase());
    if (!skill) failure('Skill not found', 404);
    return response(skillBody(await command('skill_save', { skill: { ...skill, enabled: true } })));
  }
  const skillMatch = pathname.match(/^\/api\/skills\/directory\/([^/]+)(?:\/content)?$/);
  if (skillMatch) {
    const id = decodeURIComponent(skillMatch[1]);
    const skill = (await command('skills_list')).find(item => item.id === id);
    if (method === 'PUT') {
      const merged = {
        ...(skill || {}),
        ...body,
        id,
        content: body.content ?? body.markdown ?? skill?.content ?? '',
      };
      return response(skillBody(await command('skill_save', { skill: merged })));
    }
    if (method === 'DELETE') { await command('skill_delete', { id }); return response(null, 204); }
    return response(skill ? {
      ...skillBody(skill),
      skillMd: skill.content,
      files: [],
      // A local skill is stored in the WORKSPACE, not org storage. The panel
      // builds its preview path from this, so guessing wrong sent the preview
      // to `.skills/{name}/SKILL.md` in the PROJECT scope, where nothing
      // exists — the "SKILL.md preview does not work" report.
      scope: 'workspace',
      // This build owns its skills outright, so they are editable in place:
      // no fork-to-copy dance is needed.
      editable: true,
    } : failure('Skill not found', 404));
  }
  // Attach/detach an agent's skills as ONE end-state request.
  //
  // The editor PUTs `{names:[...]}` here after saving the agent. The route did
  // not exist — it matched only installed|install|uninstall — so the request
  // 404'd, the editor's catch swallowed it as a warning, and the agent was
  // saved with NO skills attached. That is why "save agent with skills enabled"
  // never worked.
  const agentSkillSet = pathname.match(/^\/api\/skills\/agent\/([^/]+)\/skills$/);
  if (agentSkillSet && method === 'PUT') {
    const id = decodeURIComponent(agentSkillSet[1]);
    const agent = (await command('agents_list')).find(item => item.id === id);
    if (!agent) failure('Agent not found', 404);
    const wanted = Array.isArray(body.names) ? body.names : [];
    // Resolve names to ids: the stored field is `skillIds`, and the editor
    // speaks names (that is what the skill rows show).
    const catalog = await command('skills_list');
    const ids = [];
    for (const name of wanted) {
      const skill = catalog.find(item =>
        item.name.toLowerCase() === String(name).toLowerCase() || item.id === name);
      if (!skill) failure(`Skill not found: ${name}`, 404);
      ids.push(skill.id);
    }
    const saved = await command('agent_save', {
      agent: nativeAgent({ ...agent, skillIds: [...new Set(ids)] }, id, agent),
    });
    return response(agentBody(saved));
  }

  const agentSkillMatch = pathname.match(/^\/api\/skills\/agent\/([^/]+)\/(installed|install|uninstall\/([^/]+))$/);
  if (agentSkillMatch) {
    const id = decodeURIComponent(agentSkillMatch[1]);
    const agent = (await command('agents_list')).find(item => item.id === id) || { id, skillIds: [] };
    const action = agentSkillMatch[2];
    if (action === 'installed') return response((await command('skills_list')).filter(skill => (agent.skillIds || []).includes(skill.id)).map(skillBody));
    if (action === 'install') {
      const skillId = body.id || body.skillId;
      agent.skillIds = [...new Set([...(agent.skillIds || []), skillId])];
      await command('agent_save', { agent: nativeAgent(agent, id, agent) });
      return response(agentBody(agent));
    }
    agent.skillIds = (agent.skillIds || []).filter(skillId => skillId !== decodeURIComponent(agentSkillMatch[3]));
    await command('agent_save', { agent: nativeAgent(agent, id, agent) });
    return response(null, 204);
  }
  // Uninstall-for-this-project = DISABLE, never delete.
  //
  // This called `skill_delete`, which removes the skill from the shared catalog
  // outright — so flipping the per-project switch off destroyed the skill for
  // every project and every agent, with no way back except re-uploading it.
  // `enabled` is the flag the engine already consults when offering skills, so
  // turning it off is both reversible and honest about its scope.
  const uninstallSkill = pathname.match(/^\/api\/skills\/uninstall\/([^/]+)$/);
  if (uninstallSkill) {
    const key = decodeURIComponent(uninstallSkill[1]);
    const skill = (await command('skills_list')).find(item =>
      item.id === key || item.name.toLowerCase() === key.toLowerCase());
    if (!skill) failure('Skill not found', 404);
    await command('skill_save', { skill: { ...skill, enabled: false } });
    return response(null, 204);
  }

  // DELETE the skill from the catalog — the org-library action, distinct from
  // turning it off for a project. Requires an explicit `?purge=1` so no UI path
  // can reach it by accident.
  const purgeSkill = pathname.match(/^\/api\/skills\/installed\/([^/]+)$/);
  if (purgeSkill && method === 'DELETE' && query.get('purge') === '1') {
    const id = decodeURIComponent(purgeSkill[1]);
    await command('skill_delete', { id });
    return response(null, 204);
  }

  // Playbooks.
  const countPlaybookSteps = (content) => {
    const lines = String(content || '').split(/\r?\n/);
    const steps = lines.filter(l => /^\s*(?:\d+[.)]|[-*]\s+\[[ xX]\])\s+\S/.test(l)).length;
    if (steps > 0) return steps;
    return lines.filter(l => /^\s*[-*]\s+\S/.test(l)).length;
  };
  const mapPlaybook = (item) => ({
    ...item,
    name: item.name,
    description: item.description,
    content: item.content,
    tags: item.tags,
    schedule: item.schedule ?? null,
    stepCount: countPlaybookSteps(item.content),
    workspaceId: 'default',
    source: 'workspace',
  });
  if (pathname === '/api/playbooks/installed') {
    return response((await command('playbooks_list')).map(mapPlaybook));
  }
  if (pathname === '/api/playbooks/official') {
    return response([]);
  }
  const addOfficial = pathname.match(/^\/api\/playbooks\/official\/([^/]+)\/add$/);
  if (addOfficial && method === 'POST') {
    const playbook = (await command('playbooks_list')).find(item => item.id === decodeURIComponent(addOfficial[1]));
    return response(playbook ? mapPlaybook(playbook) : failure('Playbook not found', 404));
  }
  const playbookMatch = pathname.match(/^\/api\/playbooks\/([^/]+)(?:\/play)?$/);
  if (playbookMatch) {
    const key = decodeURIComponent(playbookMatch[1]);
    const list = await command('playbooks_list');
    const playbook = list.find(item =>
      item.id === key || item.name.toLowerCase() === key.toLowerCase());
    if (pathname.endsWith('/play') && method === 'POST') {
      const lines = String(playbook?.content || '')
        .split(/\r?\n/)
        .map(l => l.trim())
        .filter(l => /^(?:\d+[.)]|[-*]\s+\[[ xX]\]|[-*])\s+\S/.test(l))
        .map((l, idx) => ({
          id: `pb-${idx + 1}`,
          content: l.replace(/^(?:\d+[.)]|[-*]\s+\[[ xX]\]|[-*])\s+/, ''),
          status: 'pending',
        }));
      return response({ todos: lines });
    }
    if (method === 'PUT') {
      const next = {
        id: playbook?.id || '',
        name: body.name ?? playbook?.name ?? key,
        description: body.description ?? playbook?.description ?? '',
        content: body.markdown ?? body.content ?? playbook?.content ?? '',
        tags: body.tags ?? playbook?.tags ?? [],
        schedule: body.schedule !== undefined ? body.schedule : (playbook?.schedule ?? null),
        createdAt: playbook?.createdAt || '',
        updatedAt: '',
      };
      return response(mapPlaybook(await command('playbook_save', { playbook: next })));
    }
    if (method === 'DELETE') {
      await command('playbook_delete', { id: playbook?.id || key });
      return response(null, 204);
    }
    return response(playbook ? mapPlaybook(playbook) : failure('Playbook not found', 404));
  }

  // Knowledge bases (local content and substring retrieval, not a cloud RAG).
  if (pathname === '/api/knowledge' && method === 'GET') return response(await command('knowledge_list'));
  if (pathname === '/api/knowledge' && method === 'POST') return response(await command('knowledge_save', { knowledge: body }));
  const knowledgeMatch = pathname.match(/^\/api\/knowledge\/([^/]+)(?:\/(search|files(?:\/from-project)?))?$/);
  if (knowledgeMatch) {
    const id = decodeURIComponent(knowledgeMatch[1]);
    const area = knowledgeMatch[2];
    const kb = (await command('knowledge_list')).find(item => item.id === id);
    if (area === 'search' && method === 'POST') {
      const query = String(body.query || body.q || '').toLowerCase();
      const chunks = String(kb?.content || '').split(/\n{2,}/).filter(chunk => chunk.toLowerCase().includes(query));
      return response(chunks.map(content => ({ content, score: 1 })));
    }
    if (area === 'files' && method === 'GET') return response([]);
    if (area === 'files/from-project' && method === 'POST') {
      const project = await activeProject();
      const content = await command('fs_read', { projectId: project.id, path: body.path });
      return response(await command('knowledge_save', { knowledge: { ...kb, content: `${kb?.content || ''}\n\n${content}` } }));
    }
    if (area === 'files' && method === 'DELETE') return response(await command('knowledge_save', { knowledge: { ...kb, content: '' } }));
    if (method === 'PUT') return response(await command('knowledge_save', { knowledge: { ...body, id } }));
    if (method === 'DELETE') { await command('knowledge_delete', { id }); return response(null, 204); }
    return response(kb || failure('Knowledge base not found', 404));
  }

  // MCP manifests and live discovery.
  if (pathname === '/api/mcp/servers' && method === 'GET') return response((await command('mcp_list')).map(mcpBody));
  // PUT REPLACES the list, so it must delete what is no longer in it.
  //
  // It only ever saved. Removing a server in the UI sends the filtered list,
  // the server saved the survivors, answered 200, and the deleted server stayed
  // on disk — "it always comes back after I remove". An empty list saved
  // nothing and deleted nothing.
  if (pathname === '/api/mcp/servers' && method === 'PUT') {
    const items = Array.isArray(body.servers) ? body.servers : [body];
    const existing = await command('mcp_list');
    const saved = [];
    const keptIds = new Set();
    for (const item of items) {
      const manifest = mcpManifest(item);
      const envValues = extractPlainEnvValues(item);
      const result = await command('mcp_save', envValues ? { manifest, envValues } : { manifest });
      keptIds.add(result.id || manifest.id);
      saved.push(mcpBody(result));
    }
    // Anything that was stored and is not in the new list is gone.
    for (const old of existing) {
      if (!keptIds.has(old.id)) await command('mcp_delete', { id: old.id });
    }
    return response(saved.length === 1 ? saved[0] : saved);
  }

  // Remove ONE server by name or id. The row's own Remove action uses this, so
  // it cannot depend on a full-list round trip succeeding first.
  const mcpOne = pathname.match(/^\/api\/mcp\/servers\/([^/]+)$/);
  if (mcpOne && method === 'DELETE') {
    const key = decodeURIComponent(mcpOne[1]);
    const target = (await command('mcp_list')).find(item =>
      item.id === key || item.name.toLowerCase() === key.toLowerCase());
    if (!target) failure('MCP server not found', 404);
    await command('mcp_delete', { id: target.id });
    return response(null, 204);
  }
  if (pathname === '/api/mcp/test' && method === 'POST') {
    try {
      const manifest = mcpTestBody(body, await command('mcp_list'));
      const envValues = extractPlainEnvValues(body);
      const result = await command('mcp_test', envValues ? { manifest, envValues } : { manifest });
      return response({ ok: true, tools: result.tools, serverInfo: result.serverInfo, capabilities: result.capabilities });
    } catch (error) {
      return response({ ok: false, error: error?.message || String(error) });
    }
  }
  if (pathname === '/api/mcp/hosted' && method === 'GET') return response([]);
  if (pathname === '/api/mcp/hosted' && method === 'POST') return response(mcpBody(await command('mcp_save', { manifest: mcpManifest(body) })));
  if (pathname === '/api/mcp/discover' && method === 'GET') {
    return response(await command('mcp_discover'));
  }
  if (pathname === '/api/mcp/discover/import' && method === 'POST') {
    return response(mcpBody(await command('mcp_import_discovered', { key: body.key })));
  }

  // Prompt library stays local (per-user JSON in the desktop profile).
  if (pathname === '/api/prompt-library' || pathname === '/api/prompt-library/') {
    if (method === 'GET') return response(prompts());
    if (method === 'POST') { const item = { id: crypto.randomUUID(), scope: 'Mine', ...body }; savePrompts([...prompts(), item]); return response(item); }
  }
  const promptShareMatch = pathname.match(/^\/api\/prompt-library\/([^/]+)\/share$/);
  if (promptShareMatch && method === 'POST') {
    const id = decodeURIComponent(promptShareMatch[1]);
    const item = prompts().find(prompt => prompt.id === id);
    if (!item) failure('Prompt not found', 404);
    const shared = !(item.shared ?? item.scope === 'Company');
    const updated = { ...item, shared, scope: shared ? 'Company' : 'Mine' };
    savePrompts(prompts().map(prompt => prompt.id === id ? updated : prompt));
    return response(updated);
  }
  const promptMatch = pathname.match(/^\/api\/prompt-library\/([^/]+)$/);
  if (promptMatch) {
    const id = decodeURIComponent(promptMatch[1]);
    if (method === 'PUT') { const item = { ...body, id }; savePrompts(prompts().map(p => p.id === id ? item : p)); return response(item); }
    if (method === 'DELETE') { savePrompts(prompts().filter(p => p.id !== id)); return response(null, 204); }
  }

  // Local filesystem.
  if (pathname === '/api/storage/list') {
    const project = await activeProject();
    const entries = await command('fs_list', { projectId: project.id, path: query.get('path') || '' });
    return response({
      folders: entries.filter(entry => entry.isDirectory).map(fileBody),
      files: entries.filter(entry => !entry.isDirectory).map(fileBody),
    });
  }
  if (pathname === '/api/storage/search') {
    const scope = query.get('scope') || '';
    const projectId = scope.startsWith('project:') ? scope.slice('project:'.length) : (await activeProject()).id;
    const q = (query.get('q') || '').trim();
    if (!q) return response({ files: [] });
    const entries = await command('fs_find_files', { projectId, query: q, limit: 100 });
    return response({ files: entries.map(fileBody) });
  }
  if (pathname === '/api/storage/download') {
    const path = query.get('path') || '';
    // HONOUR THE SCOPE. This always read from the active project, so any file
    // that lives in the WORKSPACE (a skill's SKILL.md, a playbook) could not be
    // previewed: the request went to the project, where the path does not
    // exist, and the preview said "This file isn't in the workspace."
    const scope = query.get('scope') || '';
    if (scope === 'playbook-run') {
      const m = path.match(/^([^/]+)\/([^/.]+)\.md$/i);
      if (!m) failure('Invalid playbook run path', 400);
      const playbookId = decodeURIComponent(m[1]);
      const runId = decodeURIComponent(m[2]);
      const list = await command('playbook_runs_list', { id: playbookId, limit: 100 });
      const rec = (Array.isArray(list) ? list : []).find(r => r.id === runId);
      if (!rec) failure('Playbook run record not found', 404);
      const fmtDur = (ms) => (!ms || ms < 1000) ? `${ms || 0}ms` : ms < 60_000 ? `${(ms / 1000).toFixed(1)}s` : `${Math.floor(ms / 60_000)}m ${Math.round((ms % 60_000) / 1000)}s`;
      const fmtTs = (iso) => {
        try { return new Date(iso).toLocaleString(undefined, { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit', second: '2-digit' }); }
        catch { return iso || ''; }
      };
      const statusLabel = rec.status === 'notified'
        ? 'Alert sent'
        : rec.status === 'error'
          ? 'Failed'
          : rec.status === 'cancelled'
            ? 'Cancelled'
            : 'Completed';
      const lines = [
        `# ${rec.playbookName || 'Playbook Run'}`,
        '',
        `> **Status:** ${statusLabel} · **Mode:** \`${rec.mode}\` · **Trigger:** ${rec.trigger} · **Duration:** ${fmtDur(rec.durationMs)} · **Ran:** ${fmtTs(rec.startedAt)}`,
        '',
        '---',
        '',
      ];
      if (rec.output && rec.output.trim()) {
        if (rec.mode === 'script') {
          lines.push('```text', rec.output.trim(), '```');
        } else {
          lines.push(rec.output.trim());
        }
      } else if (rec.summary) {
        lines.push(rec.summary);
      }
      if (rec.error && rec.error.trim()) {
        lines.push('', '## Error', '', '```text', rec.error.trim(), '```');
      }
      return Promise.resolve(new Response(lines.join('\n'), {
        status: 200,
        headers: { 'Content-Type': 'text/plain; charset=utf-8' },
      }));
    }
    if (scope === 'workspace' || scope.startsWith('workspace:')) {
      // Previewing a playbook from PlaybooksPanel requests `.playbooks/<name>/PLAYBOOK.md`
      // while local ProductStore keeps playbooks at `workspaces/default/playbooks/<id>.md`.
      const pbPreview = path.match(/^\.?playbooks\/([^/]+)\/PLAYBOOK\.md$/i);
      if (pbPreview) {
        const key = decodeURIComponent(pbPreview[1]);
        const found = (await command('playbooks_list')).find(
          item => item.id === key || item.name.toLowerCase() === key.toLowerCase(),
        );
        if (!found) failure('Playbook not found', 404);
        return Promise.resolve(new Response(found.content || '', {
          status: 200,
          headers: { 'Content-Type': 'text/plain; charset=utf-8' },
        }));
      }
      const text = await command('workspace_read_text', { path });
      const wsType = /\.pdf$/i.test(path)
        ? 'application/pdf'
        : /\.(png|jpe?g|gif|webp|svg|mp4|webm|mp3|wav|ogg)$/i.test(path)
          ? 'application/octet-stream'
          : 'text/plain; charset=utf-8';
      return Promise.resolve(new Response(text, { status: 200, headers: { 'Content-Type': wsType } }));
    }
    const projectId = scope.startsWith('project:') ? scope.slice('project:'.length) : (await activeProject()).id;
    const bytes = await command('fs_read_bytes', { projectId, path });
    const type = /\.pdf$/i.test(path)
      ? 'application/pdf'
      : /\.(png|jpe?g|gif|webp|svg|mp4|webm|mp3|wav|ogg)$/i.test(path)
        ? 'application/octet-stream'
        : 'text/plain; charset=utf-8';
    return Promise.resolve(new Response(Uint8Array.from(bytes), { status: 200, headers: { 'Content-Type': type } }));
  }
  if (pathname === '/api/storage/upload' || pathname === '/api/storage/upload-batch') {
    const project = await activeProject();
    return response(await uploadFiles(init.body, project.id, init.onProgress, init.onServerProgress));
  }
  if (pathname === '/api/storage/file' && method === 'DELETE') {
    const project = await activeProject();
    await command('fs_delete', { projectId: project.id, path: query.get('path') }); return response(null, 204);
  }
  if (pathname === '/api/storage/folder' && method === 'POST') {
    const project = await activeProject();
    await command('fs_mkdir', { projectId: project.id, path: body.path }); return response({ path: body.path });
  }
  if (pathname === '/api/storage/folder' && method === 'DELETE') {
    const project = await activeProject();
    await command('fs_delete', { projectId: project.id, path: query.get('path') }); return response(null, 204);
  }
  if (pathname === '/api/storage/move' || pathname === '/api/storage/copy' || pathname === '/api/storage/transfer') {
    const project = await activeProject();
    const from = body.from || body.source;
    const to = body.to || body.target;
    if (!from || !to) failure('Source and target are required', 400);
    await command(pathname.endsWith('/copy') || body.mode === 'copy' ? 'fs_copy' : 'fs_move', { projectId: project.id, source: from, target: to });
    return response({ path: to });
  }
  if (pathname === '/api/storage/folder-zip') failure('Folder ZIP export is not implemented in the local app yet.', 501);
  if (pathname === '/api/storage/share' || pathname === '/api/storage/unshare') failure('Public sharing is not available in the local desktop app.', 501);
  const favicon = pathname.match(/^\/api\/storage\/app\/(.+)\/favicon\.svg$/);
  if (favicon) {
    const project = await activeProject();
    return textResponse(await command('fs_read', { projectId: project.id, path: `apps/${favicon[1]}/favicon.svg` }), 200, 'image/svg+xml');
  }
  // External directory grants: read-only access outside the project root.
  // Denied by default; the agent's denial names the directory to grant.
  // Grants are PER PROJECT: the active project is the scope. Without one there
  // is nothing to scope to, so the route says so rather than silently falling
  // back to a global list.
  if (pathname === '/api/permissions/external-directories') {
    const project = (await boot()).activeProject;
    if (!project?.id) failure('Choose a project folder first.', 400);
    if (method === 'GET') {
      return response(await command('external_directories_list', { projectId: project.id }));
    }
    if (method === 'POST') {
      const dir = typeof body.directory === 'string' ? body.directory.trim() : '';
      if (!dir) failure('A directory is required.', 400);
      // `access` is 'read' or 'write'. Default read: the safe half.
      const access = body.access === 'write' ? 'write' : 'read';
      return response(
        await command('external_directory_grant', { projectId: project.id, directory: dir, access })
          .then((directory) => ({ directory, access })),
      );
    }
  }
  // Saved shell approvals (the "allow always" patterns), per project.
  if (pathname === '/api/permissions/shell-approvals' && method === 'GET') {
    const project = (await boot()).activeProject;
    if (!project?.id) failure('Choose a project folder first.', 400);
    return response(await command('shell_approvals_list', { projectId: project.id }));
  }
  const shellRevoke = pathname.match(/^\/api\/permissions\/shell-approvals\/(.+)$/);
  if (shellRevoke && method === 'DELETE') {
    const project = (await boot()).activeProject;
    if (!project?.id) failure('Choose a project folder first.', 400);
    await command('shell_approval_revoke', {
      projectId: project.id,
      pattern: decodeURIComponent(shellRevoke[1]),
    });
    return response(null, 204);
  }

  // Set a grant's level explicitly (either direction). The POST above is
  // upgrade-only so re-adding a folder cannot silently reduce access; a
  // two-way toggle needs an operation that honours what was asked.
  const extAccess = pathname.match(/^\/api\/permissions\/external-directories\/(.+)$/);
  if (extAccess && method === 'PATCH') {
    const project = (await boot()).activeProject;
    if (!project?.id) failure('Choose a project folder first.', 400);
    const access = body.access === 'write' ? 'write' : 'read';
    await command('external_directory_set_access', {
      projectId: project.id,
      directory: decodeURIComponent(extAccess[1]),
      access,
    });
    return response({ access });
  }
  const extRevoke = pathname.match(/^\/api\/permissions\/external-directories\/(.+)$/);
  if (extRevoke && method === 'DELETE') {
    const project = (await boot()).activeProject;
    if (!project?.id) failure('Choose a project folder first.', 400);
    await command('external_directory_revoke', {
      projectId: project.id,
      directory: decodeURIComponent(extRevoke[1]),
    });
    return response(null, 204);
  }

  // Project-scoped git: status for the Changes panel, plus diff by path.
  // Separate from the legacy /api/storage/project/{id}/git/* routes below,
  // which serve the per-file history drawer.
  const projGit = pathname.match(/^\/api\/projects\/([^/]+)\/git\/(status|diff|switch)$/);
  if (projGit) {
    const id = decodeURIComponent(projGit[1]);
    const action = projGit[2];
    if (action === 'status') return response(await command('git_status_summary', { projectId: id }));
    if (action === 'switch') {
      await command('git_switch_branch', { projectId: id, branch: body.branch || '' });
      return response({ ok: true });
    }
    return textResponse(await command('git_diff', { projectId: id, path: query.get('path') || undefined }));
  }
  const gitMatch = pathname.match(/^\/api\/storage\/project\/([^/]+)\/git\/(history|file-diff|restore-file)$/);
  if (gitMatch) {
    const id = decodeURIComponent(gitMatch[1]);
    const action = gitMatch[2];
    if (action === 'history') return textResponse(await command('git_log', { projectId: id, path: query.get('path') || undefined }));
    if (action === 'file-diff') return textResponse(await command('git_diff', { projectId: id, path: query.get('path') }));
    await command('git_restore', { projectId: id, path: body.path }); return response({ ok: true });
  }

  if (pathname === '/api/antiforgery/token') return response({ token: 'local-desktop' });
  if (pathname.startsWith('/api/speech/')) failure('Speech services are not configured in this local build.', 501);
  if (pathname.startsWith('/api/wopi/')) failure('Collabora/WOPI editing is not part of the local desktop build.', 501);
  if (pathname === '/api/artifact/preview') {
    const html = bodyOf(init) || '';
    return Promise.resolve(new Response(html, {
      status: 200,
      headers: {
        'Content-Type': 'text/html; charset=utf-8',
        'Content-Security-Policy': 'sandbox allow-scripts allow-popups',
      },
    }));
  }

  failure(`No local desktop handler for ${method} ${pathname}`, 404);
}

export async function api(path, options = {}, retried = false) {
  const init = options.body instanceof FormData || options.body instanceof Blob
    ? options
    : options.body != null
      ? {
          method: options.method || 'POST',
          headers: { 'Content-Type': 'application/json', Accept: 'application/json' },
          body: JSON.stringify(options.body),
          signal: options.signal,
        }
      : { method: options.method || 'GET', signal: options.signal };
  // Tests and browser-only rendering may supply their own fetch implementation;
  // the desktop app uses the local dispatcher instead of a network server.
  let res;
  try {
    res = hasBridge() ? await dispatch(path, init) : await fetch(path, init);
  } catch (e) {
    if (e?.status !== 401) throw e;
    res = { status: 401 };
  }
  if (res.status === 401) {
    if (!retried && hasBridge()) {
      let retry = false;
      try {
        const auth = await command('auth_status');
        retry = auth?.signedIn === true;
      } catch { /* a failed status probe follows the native sign-in path */ }
      // Keep the recursive call outside the probe catch: its ApiUnauthorized
      // is terminal, not a failed auth_status probe, and must not sign in twice.
      if (retry) return api(path, options, true);
    }
    redirectLogin();
    throw new ApiUnauthorized();
  }
  if (res.status === 204) return null;
  const text = await res.text();
  let data;
  try { data = text ? JSON.parse(text) : null; } catch { data = null; }
  if (!res.ok) {
    const message = data?.error || data?.message || `Request failed (${res.status})`;
    throw new ApiError(message, res.status, data);
  }
  return data;
}

/**
 * Raw-text sibling of `api()`, for endpoints that answer with a plain body
 * (git diffs, logs, file contents).
 *
 * `api()` JSON-parses every response and treats a parse failure as "no data",
 * so a diff — which is never JSON — arrived as `null` and the panel reported
 * "no textual changes" for files that had plenty. Same auth/401 handling, no
 * parsing.
 */
export async function apiText(path, options = {}, retried = false) {
  const init = options.body != null
    ? { method: options.method || 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(options.body), signal: options.signal }
    : { method: options.method || 'GET', signal: options.signal };
  let res;
  try {
    res = hasBridge() ? await dispatch(path, init) : await fetch(path, init);
  } catch (e) {
    if (e?.status !== 401) throw e;
    res = { status: 401 };
  }
  if (res.status === 401) {
    if (!retried && hasBridge()) {
      let retry = false;
      try {
        const auth = await command('auth_status');
        retry = auth?.signedIn === true;
      } catch { /* fall through to the sign-in path */ }
      if (retry) return apiText(path, options, true);
    }
    redirectLogin();
    throw new ApiUnauthorized();
  }
  if (res.status === 204) return '';
  const text = await res.text();
  if (!res.ok) {
    let message = `Request failed (${res.status})`;
    try { const parsed = JSON.parse(text); message = parsed?.error || parsed?.message || message; } catch { /* plain-text error body */ }
    throw new ApiError(message, res.status, text);
  }
  return text;
}

export function workspacePreviewUrl(projectId, relativePath, nonce = '') {
  if (!projectId || !relativePath) return '';
  const segments = [projectId, ...String(relativePath).split('/').filter(Boolean)]
    .map((segment) => encodeURIComponent(segment))
    .join('/');
  const isWindows = typeof navigator !== 'undefined' && /windows/i.test(navigator.userAgent);
  const origin = isWindows ? 'http://workspace-preview.localhost' : 'workspace-preview://localhost';
  return `${origin}/${segments}${nonce ? `?v=${encodeURIComponent(String(nonce))}` : ''}`;
}

export function openWorkspacePreview(projectId, path, rect) {
  return command('open_workspace_preview', { projectId, path, rect });
}

export function setWorkspacePreviewBounds(projectId, rect) {
  return command('set_workspace_preview_bounds', { projectId, rect });
}

export function hideWorkspacePreview(projectId) {
  return command('hide_workspace_preview', { projectId });
}

export function redirectLogin() {
  if (!hasBridge()) return;
  // Native flow: system browser + loopback callback, never an embedded login
  // form. The router guard uses the same entry point.
  command('auth_sign_in').catch(() => {});
}

export function friendlyError(e, fallback = 'Something went wrong. Please try again.') {
  if (e instanceof ApiUnauthorized) return '';
  if (e instanceof ApiError && e.message && !e.message.startsWith('Request failed')) return e.message;
  if (e instanceof Error && typeof e.message === 'string') {
    const message = e.message.trim();
    if (message && !/^(HTTP \d+|Failed to fetch|NetworkError|TypeError|AbortError)/i.test(message)) return message;
  }
  return fallback;
}

// ---------------------------------------------------------------- EventSource

const sources = new Set();
let listening = false;

class DesktopEventSource {
  static CONNECTING = 0;
  static OPEN = 1;
  static CLOSED = 2;

  constructor(url) {
    const parsed = new URL(String(url), 'http://desktop.local');
    const match = parsed.pathname.match(/\/api\/agent\/([^/]+)\/stream/);
    this.chatId = match ? decodeURIComponent(match[1]) : null;
    this.runId = parsed.searchParams.get('runId');
    this.after = parsed.searchParams.get('after');
    this.readyState = DesktopEventSource.OPEN;
    this.listeners = new Map();
    this.onerror = null;
    this.replaying = !!this.runId;
    this.pendingEvents = [];
    sources.add(this);
    void startEventPump();
    // Defer replay by one microtask so synchronous addEventListener('done', …)
    // calls immediately after `new EventSource(…)` are always registered before
    // replayed events can fire.
    if (this.replaying) queueMicrotask(() => { if (this.readyState !== DesktopEventSource.CLOSED) void this.replay(); });
  }

  addEventListener(type, handler) {
    if (!this.listeners.has(type)) this.listeners.set(type, new Set());
    this.listeners.get(type).add(handler);
  }

  emitLocal(type, event) {
    if (this.readyState === DesktopEventSource.CLOSED) return;
    for (const handler of this.listeners.get(type) || []) handler(event);
  }

  async replay() {
    try {
      const events = await command('run_events', {
        chatId: this.chatId,
        runId: this.runId,
        after: this.after || null,
      });
      for (const item of events || []) {
        if (this.readyState === DesktopEventSource.CLOSED) break;
        this.emitLocal(item.event === 'done' ? 'done' : item.event, {
          data: item.data,
          lastEventId: item.sequence,
        });
        if (item.event === 'done') this.close();
      }
    } catch {
      if (this.readyState !== DesktopEventSource.CLOSED) this.onerror?.();
    } finally {
      this.replaying = false;
      const pending = this.pendingEvents;
      this.pendingEvents = [];
      for (const { type, event } of pending) {
        if (this.readyState === DesktopEventSource.CLOSED) break;
        this.emitLocal(type, event);
        if (type === 'done') this.close();
      }
    }
  }

  close() {
    this.readyState = DesktopEventSource.CLOSED;
    sources.delete(this);
  }
}

function deliverRunEvent(source, type, event) {
  if (source.readyState === DesktopEventSource.CLOSED) return;
  if (source.replaying) {
    source.pendingEvents.push({ type, event });
    return;
  }
  source.emitLocal(type, event);
  if (type === 'done') source.close();
}

async function startEventPump() {
  if (listening || !hasBridge()) return;
  listening = true;
  try {
    await Promise.all([
    listen('run-event', ({ payload }) => {
      let claimed = false;
      for (const source of [...sources]) {
        if (source.chatId !== payload.chatId) continue;
        if (source.runId && payload.runId && source.runId !== payload.runId) continue;
        claimed = true;
        deliverRunEvent(source, payload.event, {
          data: payload.data,
          lastEventId: payload.sequence,
        });
      }
      // A run NO stream is attached to. That is normal: the backend can start a
      // turn this window never asked for (a background job finishing and waking
      // the chat), and without this notice the transcript only updated after a
      // reload — the work happened but looked like it had not.
      if (!claimed && payload.event !== 'done' && typeof window !== 'undefined') {
        window.dispatchEvent(new CustomEvent('ajelix:unclaimed-run', { detail: payload }));
      }
    }),
    // A chat's title can be generated AFTER its run has ended (the title is
    // cosmetic and must not hold the turn open). Its own event, so the sidebar
    // and header update whichever chat is currently open.
    listen('chat-topic', ({ payload }) => {
      if (typeof window !== 'undefined') {
        window.dispatchEvent(new CustomEvent('ajelix:chat-topic', { detail: payload }));
      }
    }),
    listen('run-done', ({ payload }) => {
      let claimed = false;
      for (const source of [...sources]) {
        if (source.chatId !== payload.chatId) continue;
        if (source.runId && payload.runId && source.runId !== payload.runId) continue;
        claimed = true;
        deliverRunEvent(source, 'done', {
          data: JSON.stringify({ runId: payload.runId, sequence: payload.sequence, state: payload.state }),
          lastEventId: payload.sequence,
        });
      }
      // If no EventSource is currently attached (background chat, detached
      // stream, or run completed before attach), notify the store so sidebar
      // spinners and session streaming flags never stay stuck in Running.
      if (!claimed && typeof window !== 'undefined') {
        window.dispatchEvent(new CustomEvent('ajelix:run-done', { detail: payload }));
      }
    }),
    // Backend mutations emit `product-changed` with `{ kind, id }`. Bridge it to
    // the `aj:<kind>-changed` window events that dock panels subscribe to.
    listen('product-changed', ({ payload }) => {
      if (typeof window !== 'undefined' && payload?.kind) {
        window.dispatchEvent(new CustomEvent(`aj:${payload.kind}-changed`, { detail: payload }));
      }
    }),
    listen('playbook-run-updated', ({ payload }) => {
      if (typeof window !== 'undefined') {
        window.dispatchEvent(new CustomEvent('aj:playbooks-changed', { detail: payload }));
      }
    }),
    ]);
  } catch {
    listening = false;
  }
}

/** Read the active BYOK/custom provider configuration (never returns the raw secret). */
export async function getProviderConfig() {
  return command('provider_config_get');
}

/** Save BYOK/custom provider settings (API key stored strictly in OS keyring). */
export async function saveProviderConfig(config) {
  return command('provider_config_save', { config });
}

/** Probe a custom OpenAI-compatible provider's /models endpoint. */
export async function testProviderConfig(config) {
  return command('provider_config_test', { config });
}

/** List Ajelix Cloud status and all configured custom/local providers. */
export async function listProviders() {
  if (!hasBridge()) return { ajelixSignedIn: false, ajelixEmail: null, providers: [] };
  return command('providers_list');
}

/** Create or update a custom/local provider (API key stored in OS keyring). */
export async function upsertProvider(provider) {
  if (!hasBridge()) return null;
  return command('provider_upsert', { provider });
}

/** Remove a custom/local provider and delete its API key from the OS keyring. */
export async function deleteProvider(id) {
  if (!hasBridge()) return null;
  return command('provider_delete', { id });
}

/** Test connectivity to a custom/local provider's /models endpoint. */
export async function testProvider(provider) {
  if (!hasBridge()) return { ok: false, modelsCount: 0, sampleModels: [], error: 'Desktop runtime unavailable.' };
  return command('provider_test', { provider });
}

/** Open an external http(s)/mailto link in the user's default system browser. */
export async function openExternalUrl(url) {
  if (!url) return;
  if (hasBridge()) {
    await command('open_external_url', { url: String(url) });
    return;
  }
  if (typeof window !== 'undefined') window.open(url, '_blank', 'noopener');
}

export function installDesktopTransport() {
  if (!hasBridge()) return;
  window.EventSource = DesktopEventSource;
  void startEventPump();
  if (!window.__ajelixDesktopLinks && typeof document !== 'undefined') {
    window.__ajelixDesktopLinks = true;
    const isExternalHref = (raw) =>
      /^(https?:\/\/|mailto:)/i.test(raw) && !/^https?:\/\/(tauri\.localhost|desktop\.local)(\/|$)/i.test(raw);
    // Capture phase runs before vue-stream-markdown's own @click handler
    // (which calls preventDefault() + window.open(), blocked by WebView2).
    document.addEventListener('click', (event) => {
      if (event.button !== 0) return;
      const link = event.target?.closest?.('a[href]');
      if (!link) return;
      const raw = (link.getAttribute('href') || '').trim();
      if (!isExternalHref(raw)) return;
      event.preventDefault();
      event.stopImmediatePropagation();
      void openExternalUrl(raw).catch(() => {});
    }, true);
    const nativeOpen = window.open?.bind(window);
    window.open = (url, target, features) => {
      const raw = String(url ?? '').trim();
      if (isExternalHref(raw)) {
        void openExternalUrl(raw).catch(() => {});
        return null;
      }
      return nativeOpen ? nativeOpen(url, target, features) : null;
    };
  }
  if (window.__ajelixDesktopFetch) return;
  window.__ajelixDesktopFetch = true;
  const nativeFetch = window.fetch.bind(window);
  window.fetch = async (input, init = {}) => {
    const url = typeof input === 'string' ? input : input.url;
    if (url.startsWith('/api/') || url.startsWith('http://desktop.local/api/')) {
      return dispatch(url, init);
    }
    return nativeFetch(input, init);
  };
}

/**
 * Exposed for tests only: the pure agent mappers, so the editor→backend
 * contract can be asserted without mounting a component or a Tauri bridge.
 */
export const __agentMappers = { nativeAgent, agentBody };
