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
const command = async (name, args = {}) => {
  if (!hasBridge()) throw new ApiError(`“${name}” requires the Ajelix desktop app.`, 0);
  try { return await invoke(name, args); }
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

function mapHistory(history) {
  const chat = history?.chat || history?.Chat || {};
  const messages = (history?.messages || []).map(mapMessage);
  const run = chat.run || history?.run || null;
  return { ...chat, messages, run, isActive: run?.state === 'Running' };
}

const projectBody = (project) => ({
  ...project,
  id: project.id,
  name: project.name,
  path: project.path,
  createdAt: project.createdAt,
  updatedAt: project.updatedAt,
});
const skillBody = (skill) => ({ ...skill, id: skill.id, name: skill.name, description: skill.description, content: skill.content, enabled: skill.enabled });
const BUILTIN_AGENT_TOOLS = [
  { token: 'bash', name: 'bash', category: 'built-in', description: 'Run shell commands inside the project workspace.' },
  { token: 'read_file', name: 'read_file', category: 'built-in', description: 'Read a workspace file.' },
  { token: 'write_file', name: 'write_file', category: 'built-in', description: 'Create or replace a workspace file.' },
  { token: 'edit_file', name: 'edit_file', category: 'built-in', description: 'Make targeted edits to a workspace file.' },
  { token: 'glob', name: 'glob', category: 'built-in', description: 'Find files by glob pattern.' },
  { token: 'grep', name: 'grep', category: 'built-in', description: 'Search file contents with regular expressions.' },
  { token: 'todo_write', name: 'todo_write', category: 'built-in', description: 'Maintain the task list for this chat.' },
  { token: 'question', name: 'question', category: 'built-in', description: 'Ask structured questions when the answer changes the implementation.' },
  {
    token: 'generate_image',
    name: 'generate_image',
    category: 'capability',
    description: 'Generate an image from a text description. Use when the user asks to create, draw, design, or visualize something (illustrations, logos, posters, scenes, concept art). Write a detailed visual prompt: subject, action, style (photorealistic, watercolor, flat vector…), composition, lighting, mood. The generated image is saved to the project workspace and shown to the user inline. To refine an image, call again with an adjusted prompt describing what to keep and what to change.',
  },
  {
    token: 'memory',
    name: 'memory',
    category: 'capability',
    description: 'Save a durable fact across chats. Two stores: target="project" for per-project notes (file layout, conventions, fixes, env quirks); target="user" for the cross-project profile (name, preferences, communication style). Actions: add (append), replace (old_text = short unique substring of the entry; content = new full text), remove (old_text = short unique substring). Char-budget enforced; replace or remove an existing entry if full. One fact per entry.',
  },
  {
    token: 'ocr',
    name: 'ocr',
    category: 'capability',
    description: 'Extract ALL text from a PDF or image (scans, screenshots, photos of pages, forms, tables). Bills per page: every page of a PDF, or one page per image. Send the whole document — pass the /mnt/workspace/... path and the engine pages it. Returns the full text, page by page. Prefer this over bash-based PDF tools whenever the document is scanned or the goal is text extraction.',
  },
  {
    token: 'transcribe',
    name: 'transcribe',
    category: 'capability',
    description: 'Transcribe an AUDIO file (mp3, wav, m4a, webm, ogg, flac...) to text via speech recognition. Bills per audio second. Use when the user uploads a recording, meeting, voicemail, or podcast and wants its spoken content as text. Pass the /mnt/workspace/... path of the audio file. For PDFs or images use the ocr tool instead — this is audio only.',
  },
  {
    token: 'web_search',
    name: 'web_search',
    category: 'capability',
    description: "Search the web for current information or fetch content from a specific URL. Use 'search' mode when you need to find information, news, or data. Use 'fetch' mode when you need to scrape/read a specific web page URL.",
  },
  { token: 'recall', name: 'recall', category: 'capability', description: 'Recall exact archived conversation content after context compaction.' },
  { token: 'skill', name: 'skill', category: 'capability', description: 'Load instructions from an installed local skill.' },
  { token: 'playbook', name: 'playbook', category: 'capability', description: 'Load and follow a reusable local engineering playbook.' },
];
const DEFAULT_AGENT_TOOLS = [
  'bash', 'read_file', 'write_file', 'edit_file', 'glob', 'grep',
  'recall', 'skill', 'playbook', 'todo_write', 'question',
  'generate_image', 'memory', 'ocr', 'transcribe', 'web_search',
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
    systemPromptAppend: agent.instructions,
    promptMode: agent.promptMode || 'append',
    enabled: agent.enabled !== false,
    tools: unique([...tools, ...mcpIds.map(id => `mcp:${id}`)]),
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
    model: body.model ?? existing?.model ?? null,
    tools,
    enabled: body.enabled !== false,
    skillIds: Array.isArray(body.skillIds) ? unique(body.skillIds) : (existing?.skillIds || []),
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
  return {
    id: server.id,
    name: server.name,
    url: server.url || server.command || '',
    hasBearer: Boolean(server.headers?.Authorization || Object.keys(server.headers || {}).length || Object.keys(server.env || {}).length),
    tools: server.tools || [],
    toolsCheckedAt: server.toolsCheckedAt || null,
  };
}

function mcpManifest(body) {
  const url = body.url || body.command || '';
  const http = /^https?:\/\//i.test(url);
  return {
    id: body.id || crypto.randomUUID(),
    name: body.name || url,
    transport: http ? 'streamable-http' : 'stdio',
    command: http ? null : url,
    args: body.args || [],
    env: body.env || {},
    cwd: body.cwd || null,
    url: http ? url : null,
    headers: body.bearer ? { Authorization: { secretRef: body.secretRef || `mcp/${body.id || 'server'}/bearer` } } : (body.headers || {}),
    tools: body.tools || [],
    toolsCheckedAt: body.toolsCheckedAt || null,
    createdAt: body.createdAt || '',
    updatedAt: body.updatedAt || '',
    extra: body.extra || {},
  };
}

function mcpTestBody(body, manifests) {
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
    const bytes = new Uint8Array(await file.arrayBuffer());
    await command('fs_write_bytes', { projectId, path, content: Array.from(bytes) });
    uploaded.push(path);
    sentBytes = Math.min(totalBytes, sentBytes + file.size);
    onProgress?.(sentBytes);
    onServerProgress?.(uploaded.length, files.length);
  }
  return { uploaded, failed: [], total: files.length, done: true };
}

/**
 * A project IS a folder the user picked. Nothing here invents one: a caller
 * that needs a project and has none must surface that, not silently create a
 * folder under Documents.
 */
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
    return response(models.map(model => ({ modelId: model.id, displayName: model.name || model.id, enabled: true, official: true, effortSwitchable: true })));
  }
  if (pathname.startsWith('/api/llm/providers/') && pathname.endsWith('/models')) {
    const models = await command('models_list');
    return response(models.map(model => ({ modelId: model.id, displayName: model.name || model.id, effortSwitchable: true })));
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
  const projectMatch = pathname.match(/^\/api\/projects\/([^/]+)(?:\/(chats|icon))?$/);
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

  // Chats and run operations.
  if (pathname === '/api/bootstrap') return response(await command('app_bootstrap'));
  // Sidebar tree: every session across every project, one call.
  if (pathname === '/api/chats/all') {
    return response(await command('chats_list_all', { query: query.get('q') || undefined }));
  }
  const chatMatch = pathname.match(/^\/api\/chats\/([^/]+)(?:\/(topic|star|todos))?$/);
  if (chatMatch) {
    const id = decodeURIComponent(chatMatch[1]);
    const area = chatMatch[2];
    if (method === 'GET') {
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
    return response(skills.map(skillBody));
  }
  if (pathname === '/api/skills/categories') return response([...new Set((await command('skills_list')).map(skill => skill.category).filter(Boolean))]);
  if (pathname === '/api/skills/custom' || pathname === '/api/skills/custom/manual') {
    const input = body.skill || body;
    return response(skillBody(await command('skill_save', { skill: {
      ...input,
      content: input.content ?? input.markdown ?? '',
    } })));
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
    if (method === 'PUT') return response(skillBody(await command('skill_save', { skill: { ...body, id, content: body.content ?? body.markdown ?? '' } })));
    if (method === 'DELETE') { await command('skill_delete', { id }); return response(null, 204); }
    return response(skill ? { ...skillBody(skill), skillMd: skill.content, files: [] } : failure('Skill not found', 404));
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
  const uninstallSkill = pathname.match(/^\/api\/skills\/uninstall\/([^/]+)$/);
  if (uninstallSkill) {
    const key = decodeURIComponent(uninstallSkill[1]);
    const skill = (await command('skills_list')).find(item =>
      item.id === key || item.name.toLowerCase() === key.toLowerCase());
    if (!skill) failure('Skill not found', 404);
    await command('skill_delete', { id: skill.id });
    return response(null, 204);
  }

  // Playbooks.
  if (pathname === '/api/playbooks/installed' || pathname === '/api/playbooks/official') return response((await command('playbooks_list')).map(item => ({ ...item, name: item.name, description: item.description, content: item.content, tags: item.tags })));
  const addOfficial = pathname.match(/^\/api\/playbooks\/official\/([^/]+)\/add$/);
  if (addOfficial && method === 'POST') {
    const playbook = (await command('playbooks_list')).find(item => item.id === decodeURIComponent(addOfficial[1]));
    return response(playbook || failure('Playbook not found', 404));
  }
  const playbookMatch = pathname.match(/^\/api\/playbooks\/([^/]+)(?:\/play)?$/);
  if (playbookMatch) {
    const id = decodeURIComponent(playbookMatch[1]);
    const playbook = (await command('playbooks_list')).find(item => item.id === id);
    if (pathname.endsWith('/play') && method === 'POST') return response(await previewAgent(null, { message: `Follow this playbook:\n\n${playbook?.content || ''}` }));
    if (method === 'PUT') return response(await command('playbook_save', { playbook: { ...body, id } }));
    if (method === 'DELETE') { await command('playbook_delete', { id }); return response(null, 204); }
    return response(playbook || failure('Playbook not found', 404));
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
  if (pathname === '/api/mcp/servers' && method === 'PUT') {
    const items = Array.isArray(body.servers) ? body.servers : [body];
    const saved = [];
    for (const item of items) saved.push(mcpBody(await command('mcp_save', { manifest: mcpManifest(item) })));
    return response(saved.length === 1 ? saved[0] : saved);
  }
  if (pathname === '/api/mcp/test' && method === 'POST') {
    try {
      const manifest = mcpTestBody(body, await command('mcp_list'));
      const result = await command('mcp_test', { manifest });
      return response({ ok: true, tools: result.tools, serverInfo: result.serverInfo, capabilities: result.capabilities });
    } catch (error) {
      return response({ ok: false, error: error?.message || String(error) });
    }
  }
  if (pathname === '/api/mcp/hosted' && method === 'GET') return response([]);
  if (pathname === '/api/mcp/hosted' && method === 'POST') return response(mcpBody(await command('mcp_save', { manifest: mcpManifest(body) })));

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
  if (pathname === '/api/storage/download') {
    const project = await activeProject();
    const path = query.get('path') || '';
    const bytes = await command('fs_read_bytes', { projectId: project.id, path });
    const type = /\.(png|jpe?g|gif|webp|svg|pdf|mp4|webm|mp3|wav|ogg)$/i.test(path)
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
  let data = null;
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

export function friendlyError(e, fallback = 'Something went wrong — please contact your administrator.') {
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
    if (this.replaying) void this.replay();
  }

  addEventListener(type, handler) {
    if (!this.listeners.has(type)) this.listeners.set(type, new Set());
    this.listeners.get(type).add(handler);
  }

  emitLocal(type, event) {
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
  await listen('run-event', ({ payload }) => {
    for (const source of [...sources]) {
      if (source.chatId !== payload.chatId) continue;
      if (source.runId && payload.runId && source.runId !== payload.runId) continue;
      deliverRunEvent(source, payload.event, {
        data: payload.data,
        lastEventId: payload.sequence,
      });
    }
  });
  await listen('run-done', ({ payload }) => {
    for (const source of [...sources]) {
      if (source.chatId !== payload.chatId) continue;
      if (source.runId && payload.runId && source.runId !== payload.runId) continue;
      deliverRunEvent(source, 'done', {
        data: JSON.stringify({ runId: payload.runId, sequence: payload.sequence, state: payload.state }),
        lastEventId: payload.sequence,
      });
    }
  });
}

export function installDesktopTransport() {
  if (!hasBridge()) return;
  window.EventSource = DesktopEventSource;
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
