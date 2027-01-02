<!--
  McpPanel — external MCP (Model Context Protocol) server manager for the
  right dock. Rebuilt on the Ws design system: WsPanel frame + row anatomy;
  ALL data logic preserved (TWO usePanelFeed instances — servers + hosted —
  consolidated into one pair of refs, gallery OAuth connectors, test/save
  flow). Servers registered here are picked up by the agent on its next run.
  Backend contract (BFF-proxied /api → /cloud/v1/mcp):
  GET  /api/mcp/servers                       → [{id, name, url, hasBearer}]
  PUT  /api/mcp/servers {servers:[…]}         → saves the whole list (204).
       Existing entries carry their stable id; new entries omit it. Entries accept
       write-only bearer plaintext; absent = preserve on update.
  POST /api/mcp/test {url, id?, name?} → 200 {ok:true, tools:[{name,…}]} | 400/504 {ok:false, error:"<diagnostic>"}
-->
<script setup>
import { ref, computed } from 'vue';
import { useToast } from '../ui/toast.js';
import { useConfirm } from '../ui/confirm.js';
import { api, ApiError, ApiUnauthorized, friendlyError } from '../utils/api.js';
import { usePanelFeed } from '../composables/usePanelFeed.js';
import { openGooglePicker, PICKER_MIME } from '../utils/googlePicker.js';
import { WsDialog, WsIcon, WsIconButton, WsInput, WsButton } from '../ui/index.js';
import WsPanel from '../panels/WsPanel.vue';
import WsPanelEmpty from '../panels/WsPanelEmpty.vue';
import { useSessionStore } from '../stores/session.js';

const session = useSessionStore();
// connection:manage decides who may change the org's MCP fleet. Members hold
// connection:VIEW (they need to see what exists — agents use these servers on
// their behalf), so the panel is useful to them but Add/Delete are admin
// actions: removing a server changes what every agent in the org can reach.
const canManage = computed(() => session.user?.capabilities?.['connection:manage'] === true);

const open = defineModel('open', { type: Boolean, default: true });
// Panel contract: the shell forwards @preview/@editai to every dock panel
// (dynamic <component> drops unbound events). Only FilePanel emits them today;
// declaring here keeps the listeners out of fallthrough attrs (Vue warn).
defineEmits(['preview', 'editai']);

const toast = useToast();
const confirmSvc = useConfirm();

const servers = ref([]);    // [{ id, name, url, hasBearer, tools:[names], toolsCheckedAt, hosted }]
const query = ref('');
const hosted = ref([]);     // [{key, name, description, enabled, requiresConnection, connectionType, connected, connectUrl}] — Provided by Ajelix
const filteredServers = computed(() => {
  const q = query.value.trim().toLowerCase();
  // ALL enabled servers are "Your servers" — hosted copies (from the
  // gallery) and external ones alike, one list. Hosted rows carry the
  // catalog's display name ("Google Drive"), not the key ("drive").
  const named = servers.value.map(s => ({ ...s, displayName: hostedEntryOf(s.name)?.name || s.name }));
  if (!q) return named;
  return named.filter(s =>
    s.displayName.toLowerCase().includes(q) || s.name.toLowerCase().includes(q) ||
    (s.url || '').toLowerCase().includes(q) || (s.command || '').toLowerCase().includes(q));
});
// The hosted catalog participates in search too — hiding it while a query is
// active made hosted servers unfindable ("time" matched nothing).
const hostedFiltered = computed(() => {
  const q = query.value.trim().toLowerCase();
  if (!q) return hosted.value;
  return hosted.value.filter(h =>
    h.name.toLowerCase().includes(q) || (h.description || '').toLowerCase().includes(q));
});
// Hosted servers grouped by the gateway's category, in the gateway's declared
// order; unknown/uncategorized fall into "Other" at the end. When searching,
// categories with no matches disappear naturally.
const busy = ref('');        // row name in flight (test / remove)
const busyHosted = ref('');  // hosted key in flight
// The server persists the discovery cache (full tool definitions) inside the
// /test endpoint itself — the client never PUTs tool names back.


function connectConnector(h) {
  if (busyHosted.value || !h.connectUrl) return;
  busyHosted.value = h.key;
  // Consent popup through the BFF (/api/connections/... — authenticated proxy,
  // attaches the user's token so Google's consent shows, not a login page).
  // The callback page closes itself; on close, re-read the catalog: connected
  // flips and the row becomes enableable.
  const popup = window.open(`/api${h.connectUrl}`, 'ajelix-connect', 'width=520,height=640');
  const poll = setInterval(() => {
    if (popup?.closed !== false) {
      clearInterval(poll);
      busyHosted.value = '';
      hostedFeed.scheduleRefresh(); // force: the TTL gate would swallow loadHosted() here
    }
  }, 700);
  // Safety net: providers can take a while on consent.
  setTimeout(() => { clearInterval(poll); busyHosted.value = ''; hostedFeed.scheduleRefresh(); }, 300_000);
}

// ── Google Picker: hand existing Drive files to the org's connection ──────
// With the non-sensitive drive.file scope the app only sees files it created
// itself. The Picker is the sanctioned handover: the user picks files from
// their own Drive and that act grants per-file access. Picked files are
// recorded on the connection (ConfigJson) so the agent gets a stable list.
const pickerBusy = ref('');
const pickedOpen = ref(false);
const pickedType = ref('');
const pickedFiles = ref([]);
// Bootstrap for the dialog's Add action: token + key + app id, captured once
// when the dialog opens so Add doesn't re-round-trip the token service.
const pickedCtx = ref(null);

// Spreadsheet-only for Sheets (the connector's whole point); any file for Drive.
function pickerMimeFor(serverKey) {
  return serverKey === 'sheets' ? [PICKER_MIME.spreadsheet] : [];
}

// Opens the files dialog: what the agent may already reach, plus an Add action
// that runs the Picker. The bootstrap (token + key + app id) is fetched once
// here and reused by Add.
async function openPicker(h) {
  if (pickerBusy.value || !h?.connectionType) return;
  pickerBusy.value = h.key;
  try {
    // The server mints a short-lived token for the org's connected account and
    // returns the Picker API key + project number — the browser never holds the
    // refresh token, and no access token is persisted anywhere.
    const cfg = await api(`/api/connections/oauth/${h.connectionType}/picker`);
    pickedCtx.value = {
      key: h.key,
      connectionType: h.connectionType,
      accessToken: cfg.accessToken,
      apiKey: cfg.apiKey,
      appId: cfg.appId,
    };
    pickedType.value = h.connectionType;
    pickedFiles.value = cfg?.pickedFiles ?? [];
    pickedOpen.value = true;
  } catch (e) {
    if (e instanceof ApiUnauthorized) return;
    toast.add({ severity: 'error', summary: 'Could not load files', detail: pickerError(e), life: 6000 });
  } finally { pickerBusy.value = ''; }
}

// Runs the Picker for the dialog's connection and records the selection.
async function addFiles() {
  const ctx = pickedCtx.value;
  if (!ctx || pickerBusy.value) return;
  pickerBusy.value = ctx.key;
  try {
    const files = await openGooglePicker({
      accessToken: ctx.accessToken,
      apiKey: ctx.apiKey,
      appId: ctx.appId,
      mimeTypes: pickerMimeFor(ctx.key),
    });
    if (!files.length) return;                     // cancelled

    const r = await api(`/api/connections/oauth/${ctx.connectionType}/picked`, {
      method: 'POST',
      body: { files },
    });
    pickedFiles.value = r?.pickedFiles ?? [];
    toast.add({
      severity: 'success',
      summary: files.length === 1 ? `${files[0].name} added` : `${files.length} files added`,
      detail: 'The agent can now open these files',
      life: 4500,
    });
  } catch (e) {
    if (e instanceof ApiUnauthorized) return;
    toast.add({ severity: 'error', summary: 'File picker failed', detail: pickerError(e), life: 6000 });
  } finally { pickerBusy.value = ''; }
}

function pickerError(e) {
  const code = e instanceof ApiError ? e.message : '';
  if (code === 'picker_not_configured') {
    return 'The Google Picker is not configured on this deployment (GoogleOAuth:PickerApiKey / PickerAppId).';
  }
  if (code === 'not_connected') return 'Connect Google first.';
  if (code === 'token_unreadable' || code?.startsWith('refresh_failed')) {
    return 'The stored Google grant is no longer valid — reconnect Google.';
  }
  return e instanceof ApiError ? e.message : friendlyError(e, 'Could not open the Google Picker.');
}

async function removePicked(f) {
  try {
    const r = await api(`/api/connections/oauth/${pickedType.value}/picked/${encodeURIComponent(f.id)}`, { method: 'DELETE' });
    pickedFiles.value = r?.pickedFiles ?? [];
  } catch (e) {
    if (e instanceof ApiUnauthorized) return;
    toast.add({ severity: 'error', summary: 'Could not remove file', detail: friendlyError(e, 'Try again.'), life: 5000 });
  }
}

async function toggleHosted(h) {
  if (busyHosted.value) return;
  busyHosted.value = h.key;
  try {
    const r = await api('/api/mcp/hosted', { method: 'POST', body: { key: h.key, enable: !h.enabled } });
    h.enabled = !!r?.enabled;
    // Server-side enable auto-discovers and caches tools; one silent reload
    // brings My servers up to date with the new row (tools included).
    serversFeed.scheduleRefresh();   // enable auto-discovers tools server-side — confirm with the forced reload
    toast.add({
      severity: h.enabled ? 'success' : 'info',
      summary: h.enabled
        ? `${h.name} enabled${r?.tools ? ` — ${r.tools} ${r.tools === 1 ? 'tool' : 'tools'} discovered` : ''}`
        : `${h.name} disabled`,
      detail: h.enabled ? 'The agent picks it up on its next run' : 'The agent no longer sees this server',
      life: 4500,
    });
  } catch (e) {
    if (e instanceof ApiUnauthorized) return;
    toast.add({ severity: 'error', summary: `${h.name} update failed`, detail: e instanceof ApiError ? e.message : friendlyError(e, 'Could not update the server — please try again.'), life: 5000 });
    hostedFeed.scheduleRefresh();   // snap the switch back to server truth
  } finally { busyHosted.value = ''; }
}

// Data lifecycle via usePanelFeed — TWO instances (servers + hosted), each
// with its own TTL and error semantics: the servers list errors visibly,
// the hosted catalog degrades silently (unavailable → section hides).
// Mutation reloads: the panel's own scheduleRefresh forces the servers feed;
// toggleHosted's response already carries the enabled state, so the hosted
// instance needs no event wiring.
const serversFeed = usePanelFeed({
  open,
  eventName: 'aj:mcp-changed',
  ttlMs: 30_000,
  errorMessage: 'Could not load MCP servers',
  fetch: async () => {
    const rows = await api('/api/mcp/servers');
    servers.value = Array.isArray(rows) ? rows : (rows?.servers ?? []);
    return rows;
  },
});
const hostedFeed = usePanelFeed({
  open,
  ttlMs: 30_000,
  fetch: async () => {
    const rows = await api('/api/mcp/hosted');
    hosted.value = Array.isArray(rows) ? rows : (rows?.servers ?? []);
    return rows;
  },
});
const loading = serversFeed.loading;
const error = serversFeed.error;
// Exposed load = the servers feed (the externally-called contract); a local
// wrapper so template Retry binds to the same function.
function load(opts) { return serversFeed.load(opts); }

function shortUrl(raw) {
  try {
    const u = new URL(raw);
    const path = u.pathname.replace(/\/+$/, '');
    return u.host + (path && path !== '/' ? path : '');
  } catch { return raw; }
}

function isStdioServer(s) {
  return s?.transport === 'stdio' || (!s?.url && Boolean(s?.command));
}

function formatCommandLine(s) {
  if (!s?.command) return '';
  const args = Array.isArray(s.args) ? s.args : [];
  return [s.command, ...args].join(' ');
}

/**
 * Splits a shell-style command string (e.g. `uvx blender-mcp` or
 * `python "C:\My Scripts\server.py" --port 9876`) into `{ command, args }`.
 */
function parseCommandLine(raw) {
  const tokens = [];
  let cur = '';
  let quote = '';
  for (let i = 0; i < raw.length; i++) {
    const ch = raw[i];
    if (quote) {
      if (ch === quote) { quote = ''; }
      else { cur += ch; }
    } else if (ch === '"' || ch === "'") {
      quote = ch;
    } else if (/\s/.test(ch)) {
      if (cur) { tokens.push(cur); cur = ''; }
    } else {
      cur += ch;
    }
  }
  if (cur) tokens.push(cur);
  return { command: tokens[0] || '', args: tokens.slice(1) };
}

function parseEnvLines(raw) {
  const env = {};
  for (const line of String(raw || '').split(/\r?\n/)) {
    const trimmed = line.trim();
    if (!trimmed || trimmed.startsWith('#')) continue;
    const eq = trimmed.indexOf('=');
    if (eq <= 0) return { error: `Invalid env line "${trimmed}" — use KEY=VALUE.` };
    const k = trimmed.slice(0, eq).trim();
    const v = trimmed.slice(eq + 1).trim();
    if (!k) return { error: `Invalid env line "${trimmed}" — key is empty.` };
    env[k] = v;
  }
  return { env };
}

function formatEnvLines(env) {
  if (!env || typeof env !== 'object') return '';
  return Object.entries(env)
    .filter(([, v]) => typeof v === 'string')
    .map(([k, v]) => `${k}=${v}`)
    .join('\n');
}

// ── Row: Test ──
async function testServer(name) {
  const s = servers.value.find(x => x.name === name);
  if (!s || busy.value) return;
  busy.value = name;
  try {
    // The stable id selects the stored row even across a rename, so the server
    // can use its bearer and persist the discovered tool definitions.
    const body = isStdioServer(s)
      ? {
          ...(s.id ? { id: s.id } : {}),
          name,
          transport: 'stdio',
          command: s.command,
          args: Array.isArray(s.args) ? s.args : [],
          ...(s.env && Object.keys(s.env).length ? { env: s.env } : {}),
          ...(s.cwd ? { cwd: s.cwd } : {}),
        }
      : { ...(s.id ? { id: s.id } : {}), name, url: s.url };
    const r = await api('/api/mcp/test', { method: 'POST', body });
    if (r?.ok) {
      const count = r.tools?.length ?? 0;
      servers.value = servers.value.map(x => x.name === name
        ? { ...x, tools: (r.tools ?? []).map(t => t.name), toolsCheckedAt: new Date().toISOString() }
        : x);
      toast.add({ severity: 'success', summary: `${name} responded`, detail: `${count} ${count === 1 ? 'tool' : 'tools'} discovered`, life: 4000 });
    } else {
      toast.add({ severity: 'error', summary: `${name} test failed`, detail: r?.error || 'The MCP server did not respond.', life: 5000 });
    }
  } catch (e) {
    if (e instanceof ApiUnauthorized) return;
    // Test failures (400/504) carry a user-meaningful diagnostic in the error
    // body; api() promotes it to ApiError.message. Anything else → generic.
    toast.add({ severity: 'error', summary: 'Test failed', detail: e instanceof ApiError ? e.message : friendlyError(e, 'Could not reach the MCP server — please try again.'), life: 5000 });
  } finally { busy.value = ''; }
}

// ── Row: Remove (PrimeVue confirm; the PUT list drops the entry and the
// server cleans up the dropped server's bearer secret) ──
async function remove(name) {
  if (busy.value) return;
  confirmSvc.require({
    header: 'Remove MCP server',
    message: `Remove "${name}"? The agent loses access to its tools on the next run. This cannot be undone.`,
    acceptLabel: 'Remove',
    rejectLabel: 'Cancel',
    accept: async () => {
      busy.value = name;
      try {
        // DELETE this ONE server, then re-read. A list-PUT reported success
        // while the server stayed on disk, so the row came back on the next
        // load and the toast had lied.
        await api(`/api/mcp/servers/${encodeURIComponent(name)}`, { method: 'DELETE' });
        window.dispatchEvent(new CustomEvent('aj:mcp-changed'));
        const still = (await api('/api/mcp/servers')) || [];
        const left = (Array.isArray(still) ? still : []).find(x => x.name === name);
        if (left) throw new Error('The server was not removed');
        servers.value = Array.isArray(still) ? still : [];
        toast.add({ severity: 'success', summary: `${name} removed`, detail: 'The agent no longer sees this server', life: 4000 });
      } catch (e) {
        if (!(e instanceof ApiUnauthorized)) toast.add({ severity: 'error', summary: 'Remove failed', detail: friendlyError(e, 'Could not remove the server — please try again.'), life: 4000 });
      } finally { busy.value = ''; }
    },
  });
}

// PUT body for the whole list. Hosted (Ajelix-provided) servers are
// platform-managed: they are NOT the client's to send, and the server pins them
// back into the persisted list on every save. Echoing them made every save
// reject with "'drive' is a reserved Ajelix-provided server name" as soon as the
// org had one — which is why no new server could be added (found live
// 2026-10-24).
const saveable = (rows) => rows
  .filter(s => !s.hosted)
  .map(s => {
    if (isStdioServer(s)) {
      const entry = {
        ...(s.id ? { id: s.id } : {}),
        name: s.name,
        transport: 'stdio',
        command: s.command,
        args: Array.isArray(s.args) ? s.args : [],
      };
      if (s.env && Object.keys(s.env).length) entry.env = s.env;
      if (s.cwd) entry.cwd = s.cwd;
      return entry;
    }
    const entry = { ...(s.id ? { id: s.id } : {}), name: s.name, url: s.url };
    if (s.bearer) entry.bearer = s.bearer;
    if (s.clearBearer) entry.clearBearer = true;
    return entry;
  });

// ── Add / Edit dialog ──
// Same name rules as every folder-backed store in this codebase: folder-safe
// characters only (no slashes → no path traversal), 1–64 chars, unique.
const formOpen = ref(false);
const formMode = ref('add'); // 'add' | 'edit'
const form = ref({
  transport: 'streamable-http', // 'streamable-http' | 'stdio'
  name: '',
  url: '',
  bearer: '',
  commandLine: '',
  envText: '',
  cwd: '',
});
const jsonImportOpen = ref(false);
const jsonImportText = ref('');
const discovered = ref([]);      // [{ key, name, description, source, status, alreadyAdded, ... }]
const discoverLoading = ref(false);
const importingKey = ref('');
const customFormOpen = ref(false);
const formError = ref('');
const formBusy = ref(false);
const formDone = ref(null);  // success feedback: { tools: [{name,…}] }
const original = ref(null);  // when editing: { id, name, hasBearer }
// Discovered-tools viewer inside the edit dialog (edit mode only): shows the
// persisted cache, "Refresh" re-runs the handshake and persists the result.
const formTools = ref({ names: [], checkedAt: null, refreshing: false, error: '' });

async function refreshFormTools() {
  if (formTools.value.refreshing) return;
  formTools.value.refreshing = true;
  formTools.value.error = '';
  try {
    // The stable id selects the stored row even while its name is being edited;
    // the server uses its bearer and persists the refreshed discovery cache.
    let body;
    if (form.value.transport === 'stdio') {
      const { command, args } = parseCommandLine(form.value.commandLine.trim());
      const parsedEnv = parseEnvLines(form.value.envText);
      if (parsedEnv.error) { formTools.value.error = parsedEnv.error; return; }
      body = {
        ...(original.value.id ? { id: original.value.id } : {}),
        name: original.value.name,
        transport: 'stdio',
        command,
        args,
        ...(Object.keys(parsedEnv.env).length ? { env: parsedEnv.env } : {}),
        ...(form.value.cwd.trim() ? { cwd: form.value.cwd.trim() } : {}),
      };
    } else {
      body = {
        ...(original.value.id ? { id: original.value.id } : {}),
        name: original.value.name,
        url: form.value.url.trim(),
      };
    }
    const r = await api('/api/mcp/test', { method: 'POST', body });
    if (!r?.ok) { formTools.value.error = r?.error || 'The MCP server did not respond.'; return; }
    formTools.value = { names: (r.tools ?? []).map(t => t.name), checkedAt: new Date().toISOString(), refreshing: false, error: '' };
    servers.value = servers.value.map(x => (original.value.id ? x.id === original.value.id : x.name === original.value.name)
      ? { ...x, tools: formTools.value.names, toolsCheckedAt: formTools.value.checkedAt }
      : x);
  } catch (e) {
    if (e instanceof ApiUnauthorized) return;
    formTools.value.error = e instanceof ApiError ? e.message : friendlyError(e, 'Could not reach the MCP server — please try again.');
  } finally { formTools.value.refreshing = false; }
}

function toolsAge(ts) {
  if (!ts) return '';
  const mins = Math.round((Date.now() - new Date(ts).getTime()) / 60000);
  if (mins < 1) return 'just now';
  if (mins < 60) return `${mins}m ago`;
  const h = Math.round(mins / 60);
  if (h < 24) return `${h}h ago`;
  return `${Math.round(h / 24)}d ago`;
}

// Server gallery (the agent-gallery pattern): official hosted servers as
// cards + "connect a custom MCP server" as the quiet dashed default. The
// panel itself lists only YOUR servers (enabled hosted + external) — the
// official catalog surfaces at the moment of adding, not as a permanent
// section.
// Official servers NOT yet enabled (enabled ones already sit in "Your
// servers" via the /mcp/servers listing).
// The hosted catalog entry behind a "Your servers" row (matched by key).
function hostedEntryOf(name) {
  return hosted.value.find(h => h.key === name) || null;
}

// Delete a hosted server from Your servers (the KB-row trash pattern):
// confirm → the disable path removes it from the workspace → the row leaves.
// Re-add any time from the Add-server gallery.
function removeHosted(s) {
  const h = hostedEntryOf(s.name);
  if (!h || busyHosted.value) return;
  confirmSvc.require({
    header: 'Remove server',
    message: `Remove "${h.name}"? Its ${s.tools?.length || 0} tools stop being available to agents. You can re-add it from Add server.`,
    acceptLabel: 'Remove', rejectLabel: 'Cancel',
    accept: async () => { await toggleHosted(h); },   // disable = remove from the org list
  });
}

// "Add server" for everyone, but members cannot complete it. Telling them WHY
// up front is better than letting them fill a form that 403s on save.
function startAdd() {
  if (!canManage.value) {
    toast.add({
      severity: 'info',
      summary: 'Permission required',
      detail: 'You do not have permission to add or remove MCP servers. Please try again.',
      life: 7000,
    });
    return;
  }
  // No gallery step: hosted servers are not surfaced in this panel, so "+"
  // goes straight to the custom-server form.
  openForm();
}

function openForm(defaultTransport = 'streamable-http') {
  formMode.value = 'add';
  original.value = null;
  form.value = {
    transport: defaultTransport,
    name: '',
    url: '',
    bearer: '',
    commandLine: '',
    envText: '',
    cwd: '',
  };
  jsonImportOpen.value = false;
  jsonImportText.value = '';
  customFormOpen.value = false;
  formError.value = '';
  formDone.value = null;
  formOpen.value = true;
  void loadDiscovered();
}

async function loadDiscovered() {
  discoverLoading.value = true;
  try {
    const rows = await api('/api/mcp/discover');
    discovered.value = Array.isArray(rows) ? rows : [];
  } catch {
    discovered.value = [];
  } finally {
    discoverLoading.value = false;
  }
}

async function connectDiscovered(item) {
  if (importingKey.value || item.alreadyAdded) return;
  importingKey.value = item.key;
  formError.value = '';
  try {
    const saved = await api('/api/mcp/discover/import', {
      method: 'POST',
      body: { key: item.key },
    });
    if (saved && saved.name) {
      servers.value = [...servers.value.filter(s => s.id !== saved.id), saved];
      discovered.value = discovered.value.map(d =>
        d.key === item.key ? { ...d, alreadyAdded: true } : d,
      );
      window.dispatchEvent(new CustomEvent('aj:mcp-changed'));
      // Best-effort live discovery right after 1-click connect.
      const testBody = isStdioServer(saved)
        ? {
            id: saved.id,
            name: saved.name,
            transport: 'stdio',
            command: saved.command,
            args: saved.args || [],
          }
        : { id: saved.id, name: saved.name, url: saved.url };
      let toolCount = 0;
      try {
        const probe = await api('/api/mcp/test', { method: 'POST', body: testBody });
        if (probe?.ok && Array.isArray(probe.tools)) {
          toolCount = probe.tools.length;
          servers.value = servers.value.map(x =>
            x.id === saved.id
              ? { ...x, tools: probe.tools.map(t => t.name), toolsCheckedAt: new Date().toISOString() }
              : x,
          );
        }
      } catch { /* saved successfully even if target app isn't open yet */ }
      toast.add({
        severity: 'success',
        summary: `${saved.name} connected`,
        detail: toolCount
          ? `${toolCount} ${toolCount === 1 ? 'tool' : 'tools'} discovered — ready to use`
          : 'Saved — open the app when ready and the agent will pick it up',
        life: 4500,
      });
    }
  } catch (e) {
    if (!(e instanceof ApiUnauthorized)) {
      formError.value = e instanceof ApiError ? e.message : friendlyError(e, 'Could not connect this server.');
    }
  } finally {
    importingKey.value = '';
  }
}
function openEdit(s) {
  formMode.value = 'edit';
  original.value = { id: s.id, name: s.name, hasBearer: !!s.hasBearer };
  const stdio = isStdioServer(s);
  form.value = {
    transport: stdio ? 'stdio' : 'streamable-http',
    name: s.name,
    url: stdio ? '' : (s.url || ''),
    bearer: '',
    commandLine: stdio ? formatCommandLine(s) : '',
    envText: stdio ? formatEnvLines(s.env) : '',
    cwd: stdio ? (s.cwd || '') : '',
  };
  jsonImportOpen.value = false;
  jsonImportText.value = '';
  formError.value = '';
  formDone.value = null;
  formTools.value = { names: Array.isArray(s.tools) ? s.tools : [], checkedAt: s.toolsCheckedAt || null, refreshing: false, error: '' };
  formOpen.value = true;
}

/**
 * Parses a pasted standard `mcpServers` JSON snippet
 * (e.g. `{ "mcpServers": { "blender": { "command": "uvx", "args": ["blender-mcp"] } } }`)
 * and fills the Add form automatically.
 */
function applyJsonSnippet() {
  formError.value = '';
  const raw = jsonImportText.value.trim();
  if (!raw) { formError.value = 'Paste a JSON config block first.'; return; }
  let parsed;
  try { parsed = JSON.parse(raw); } catch { formError.value = 'Invalid JSON — check quotes and braces.'; return; }
  const map = parsed?.mcpServers && typeof parsed.mcpServers === 'object' ? parsed.mcpServers : parsed;
  let serverName = '';
  let cfg = null;
  if (map && typeof map === 'object' && (map.command || map.url)) {
    serverName = map.name || form.value.name || '';
    cfg = map;
  } else if (map && typeof map === 'object') {
    const entries = Object.entries(map).filter(([, v]) => v && typeof v === 'object' && (v.command || v.url));
    if (!entries.length) {
      formError.value = 'No MCP server with "command" or "url" found in JSON.';
      return;
    }
    [serverName, cfg] = entries[0];
  }
  if (!cfg) { formError.value = 'Could not read server config from JSON.'; return; }
  if (serverName) form.value.name = serverName;
  if (cfg.command) {
    form.value.transport = 'stdio';
    const args = Array.isArray(cfg.args) ? cfg.args.map(a => /\s/.test(a) ? `"${a}"` : a) : [];
    form.value.commandLine = [cfg.command, ...args].join(' ');
    form.value.envText = formatEnvLines(cfg.env);
    form.value.cwd = cfg.cwd || '';
  } else if (cfg.url) {
    form.value.transport = 'streamable-http';
    form.value.url = cfg.url;
  }
  jsonImportOpen.value = false;
  jsonImportText.value = '';
}

function validateForm() {
  const name = form.value.name.trim();
  if (!name) return 'Name is required.';
  if (name.length > 64) return 'Keep the name under 64 characters.';
  if (!/^[A-Za-z0-9][A-Za-z0-9 _.-]*$/.test(name)) return 'Use letters, numbers, spaces, dots, dashes or underscores — no slashes.';
  const others = formMode.value === 'edit'
    ? servers.value.filter(s => original.value?.id ? s.id !== original.value.id : s.name !== original.value?.name)
    : servers.value;
  if (others.some(s => s.name.toLowerCase() === name.toLowerCase())) return 'A server with this name already exists.';
  if (form.value.transport === 'stdio') {
    const { command } = parseCommandLine(form.value.commandLine.trim());
    if (!command) return 'Command is required (e.g. uvx blender-mcp).';
    const parsedEnv = parseEnvLines(form.value.envText);
    if (parsedEnv.error) return parsedEnv.error;
    return '';
  }
  const url = form.value.url.trim();
  if (!url) return 'URL is required.';
  let u;
  try { u = new URL(url); } catch { return 'Enter a valid URL.'; }
  if (u.protocol !== 'http:' && u.protocol !== 'https:') return 'Only http:// or https:// URLs are supported.';
  return '';
}

// Save the full list first so a newly entered bearer is available to the
// discovery request. Plaintext is included only in that server's PUT entry.
async function save() {
  const err = validateForm();
  formError.value = err;
  if (err) return;
  const name = form.value.name.trim();
  const stdio = form.value.transport === 'stdio';
  const editing = formMode.value === 'edit';

  let rowPayload;
  let token = '';
  let keepsBearer = false;
  if (stdio) {
    const { command, args } = parseCommandLine(form.value.commandLine.trim());
    const { env } = parseEnvLines(form.value.envText);
    const cwd = form.value.cwd.trim();
    rowPayload = {
      name,
      transport: 'stdio',
      command,
      args,
      ...(Object.keys(env).length ? { env } : {}),
      ...(cwd ? { cwd } : {}),
    };
  } else {
    const url = form.value.url.trim();
    token = form.value.bearer.trim();
    keepsBearer = !!token || (editing && !!original.value?.hasBearer);
    rowPayload = { name, url };
  }

  formBusy.value = true;
  formDone.value = null;
  let persisted = false;
  try {
    let updated;
    if (editing) {
      updated = servers.value.map(s => (original.value?.id ? s.id === original.value.id : s.name === original.value.name)
        ? { ...(s.id ? { id: s.id } : {}), ...rowPayload }
        : s);
    } else {
      updated = [...servers.value, rowPayload];
    }
    const putServers = saveable(updated);
    if (!stdio && token) putServers.find(s => s.name === name).bearer = token;
    await api('/api/mcp/servers', { method: 'PUT', body: { servers: putServers } });
    persisted = true;

    const entry = updated.find(s => s.name === name);
    if (entry && !stdio) entry.hasBearer = keepsBearer;
    servers.value = updated;
    window.dispatchEvent(new CustomEvent('aj:mcp-changed'));

    const testBody = { ...(entry?.id ? { id: entry.id } : {}), ...rowPayload };
    const r = await api('/api/mcp/test', { method: 'POST', body: testBody });
    if (!r?.ok) {
      formError.value = `Server saved, but the test failed: ${r?.error || 'The MCP server did not respond.'}`;
      return;
    }
    const tools = Array.isArray(r.tools) ? r.tools : [];
    if (entry) {
      entry.tools = tools.map(t => t.name);
      entry.toolsCheckedAt = new Date().toISOString();
    }
    formDone.value = { tools };
    toast.add({
      severity: 'success',
      summary: `${name} saved`,
      detail: tools.length ? `${tools.length} ${tools.length === 1 ? 'tool' : 'tools'} discovered — the agent picks it up on its next run` : 'Saved — no tools discovered yet, the agent picks it up on its next run',
      life: 5000,
    });
  } catch (e) {
    if (e instanceof ApiUnauthorized) return;
    const detail = e instanceof ApiError ? e.message : friendlyError(e, 'Please try again.');
    formError.value = persisted ? `Server saved, but the test failed: ${detail}` : detail;
  } finally { formBusy.value = false; }
}

function closeForm() { formOpen.value = false; }

// `saveable` is exposed for the wiring test: the hosted-echo regression is
// invisible in the DOM and only shows up in the PUT body.
defineExpose({ load, saveable });
</script>

<template>
  <WsPanel v-model:open="open" panel-id="mcp" title="MCP" :count="servers.length || null"
           hint="MCP servers are connected per workspace. Switching workspace shows a different set."
           :busy="loading" :error="error" @retry="load" :width="272">
    <template #search>
      <input v-model="query" type="text" placeholder="Search servers" aria-label="Search servers"
             class="panel-search" />
    </template>
    <template #actions>
      <!-- Kept visible for members on purpose: hiding it leaves them with no
           hint that servers CAN be added, or who to ask. Clicking explains. -->
      <WsIconButton icon="plus" label="Add server" @click="startAdd" />
    </template>

    <!-- No matches anywhere while searching -->
    <WsPanelEmpty v-if="query && !filteredServers.length && !hostedFiltered.length" icon="search" label="No matches"
                  hint="No servers match your search." />
    <WsPanelEmpty v-else-if="!filteredServers.length" icon="server" label="No servers in this workspace"
                  hint="Enable a hosted server or connect your own. Servers belong to this workspace only — switching workspace shows a different set."
                  cta-label="Add server" cta-variant="primary" @cta="startAdd" />
    <ul v-else class="ws-rc-list">
      <li v-for="s in filteredServers" :key="s.id || s.name" class="ws-rc-card">
        <div class="ws-rc-main row-main" :class="{ 'ws-rc-static': s.hosted }" role="button" tabindex="0"
             :aria-label="`${s.hosted ? 'Hosted server' : 'Edit MCP server'} ${s.displayName || s.name}`"
             @click="!s.hosted && openEdit(s)"
             @keydown.enter="!s.hosted && openEdit(s)" @keydown.space.prevent="!s.hosted && openEdit(s)">
          <div class="ws-rc-top">
            <WsIcon name="server" :size="14" :class="s.tools?.length ? 'led-on' : 'led-off'" class="ws-rc-icon" />
            <span class="ws-rc-title ws-truncate" :title="s.displayName || s.name">{{ s.displayName || s.name }}</span>
            <span v-if="isStdioServer(s)" class="ws-rc-tag">local</span>
            <span v-if="s.tools?.length" class="ws-rc-tag ws-rc-tag--mono">
              {{ s.tools.length === 1 ? '1 tool' : `${s.tools.length} tools` }}
            </span>
          </div>
          <p v-if="!s.hosted && isStdioServer(s) && s.command" class="ws-rc-desc mcp-url ws-truncate" :title="formatCommandLine(s)">{{ formatCommandLine(s) }}</p>
          <p v-else-if="!s.hosted && s.url" class="ws-rc-desc mcp-url ws-truncate" :title="s.url">{{ shortUrl(s.url) }}</p>
          <div class="ws-rc-foot">
            <span class="ws-rc-meta ws-truncate" :title="s.toolsCheckedAt ? new Date(s.toolsCheckedAt).toLocaleString() : ''">
              <template v-if="s.toolsCheckedAt">Checked {{ toolsAge(s.toolsCheckedAt) }}</template>
              <template v-else-if="s.hosted">Hosted server</template>
              <template v-else>Not tested yet</template>
            </span>
            <span class="ws-rc-actions">
              <template v-if="!s.hosted">
                <WsButton type="button" variant="secondary" size="sm"
                          :class="{ 'test-btn-quiet': s.tools?.length }"
                          :disabled="busy === s.name" @click.stop="testServer(s.name)">
                  {{ busy === s.name ? 'Testing…' : (s.tools?.length ? 'Re-test' : 'Test') }}
                </WsButton>
              </template>
              <template v-else-if="hostedEntryOf(s.name)">
                <button v-if="hostedEntryOf(s.name).requiresConnection && !hostedEntryOf(s.name).connected"
                        type="button" class="connect-link"
                        :disabled="busyHosted === s.name"
                        :title="`Connect ${hostedEntryOf(s.name).connectionType === 'google' ? 'Google' : hostedEntryOf(s.name).connectionType} to use this server`"
                        @click.stop="connectConnector(hostedEntryOf(s.name))">
                  Connect
                </button>
                <button v-else-if="hostedEntryOf(s.name).requiresConnection && hostedEntryOf(s.name).connected && canManage"
                        type="button" class="connect-link"
                        :disabled="pickerBusy === s.name"
                        :title="`Choose ${s.name} files the agent may open`"
                        @click.stop="openPicker(hostedEntryOf(s.name))">
                  {{ pickerBusy === s.name ? 'Opening…' : 'Files' }}
                </button>
                <WsIconButton v-if="canManage" icon="trash" small label="Remove" danger
                              class="ws-rc-reveal" :disabled="busyHosted === s.name"
                              @click.stop="removeHosted(s)" />
              </template>
            </span>
          </div>
        </div>
      </li>
    </ul>
  </WsPanel>

  <!-- Picked files: what the agent may open on this connection. Removing a row
       drops it from the list; the Google-side grant is per-file and remains
       until the connection is disconnected. -->
  <WsDialog :open="pickedOpen" width="480px" @close="pickedOpen = false">
    <template #title>
      <span>Files the agent can open</span>
      <span class="dialog-sub">Picked from the connected Google account</span>
    </template>
    <div class="dlg-col">
      <ul v-if="pickedFiles.length" class="ws-rc-list">
        <li v-for="f in pickedFiles" :key="f.id" class="ws-rc-card">
          <div class="ws-rc-main ws-rc-static">
            <div class="ws-rc-top">
              <span class="ws-rc-title ws-truncate">{{ f.name || f.id }}</span>
              <WsIconButton icon="trash" small label="Remove" danger
                            class="ws-rc-reveal" @click.stop="removePicked(f)" />
            </div>
            <p v-if="f.mimeType" class="ws-rc-desc ws-truncate">{{ f.mimeType }}</p>
          </div>
        </li>
      </ul>
      <p v-else class="field-hint">
        No files picked yet. The agent can only open files you choose here — with
        the non-sensitive Drive permission it cannot browse your whole Drive.
      </p>
      <button type="button" class="src-card" :disabled="!!pickerBusy" @click="addFiles">
        <WsIcon name="plus" :size="14" />
        {{ pickerBusy ? 'Opening Google…' : 'Choose files from Google Drive' }}
      </button>
    </div>
  </WsDialog>

  <!-- Add / edit server: 1-click auto-detected local apps & existing local MCP
       configs first, with custom URL / stdio / JSON fallback tucked cleanly below. -->
  <WsDialog :open="formOpen" :dismissible="!formBusy && !importingKey" width="460px"
            @close="!formBusy && !importingKey && (formOpen = false)">
    <template #title>{{ formMode === 'edit' ? 'Edit MCP server' : 'Connect MCP server' }}</template>
    <div class="dlg-col">
      <!-- Auto-detected local apps & already-configured AI tool MCPs (add mode) -->
      <div v-if="formMode === 'add' && (discoverLoading || discovered.length)" class="discover-section">
        <div class="discover-head">
          <span class="microlabel">Detected on this PC</span>
          <span v-if="discoverLoading" class="lbl-soft">Scanning…</span>
        </div>
        <ul v-if="discovered.length" class="discover-list">
          <li v-for="item in discovered" :key="item.key" class="discover-row">
            <div class="discover-info">
              <div class="discover-top">
                <span class="discover-dot" :class="`dot--${item.status}`" />
                <span class="discover-name">{{ item.name }}</span>
                <span class="ws-rc-tag">
                  {{ item.status === 'running' ? 'Running' : item.status === 'imported' ? `From ${item.source}` : item.status === 'installed' ? 'Installed' : item.source }}
                </span>
              </div>
              <p class="discover-desc">{{ item.description }}</p>
            </div>
            <WsButton v-if="!item.alreadyAdded" type="button"
                      :variant="item.status === 'running' || item.status === 'imported' ? 'primary' : 'secondary'"
                      size="sm" :disabled="!!importingKey || formBusy"
                      @click="connectDiscovered(item)">
              {{ importingKey === item.key ? 'Connecting…' : (item.status === 'imported' ? 'Import' : 'Connect') }}
            </WsButton>
            <span v-else class="discover-added">Added</span>
          </li>
        </ul>
      </div>

      <button v-if="formMode === 'add' && discovered.length && !customFormOpen"
              type="button" class="src-card" :disabled="formBusy || !!importingKey"
              @click="customFormOpen = true">
        <WsIcon name="plus" :size="14" />
        Configure custom server (URL, command, or JSON)
      </button>

      <template v-if="formMode === 'edit' || customFormOpen || !discovered.length">
      <div class="transport-row">
        <div class="segmented" role="tablist" aria-label="MCP transport">
          <button type="button" role="tab" :aria-selected="form.transport === 'streamable-http'"
                  class="seg-btn" :class="{ active: form.transport === 'streamable-http' }"
                  :disabled="formBusy" @click="form.transport = 'streamable-http'; formError = ''">
            Remote URL
          </button>
          <button type="button" role="tab" :aria-selected="form.transport === 'stdio'"
                  class="seg-btn" :class="{ active: form.transport === 'stdio' }"
                  :disabled="formBusy" @click="form.transport = 'stdio'; formError = ''">
            Local app (stdio)
          </button>
        </div>
        <button v-if="formMode === 'add'" type="button" class="connect-link"
                :disabled="formBusy" @click="jsonImportOpen = !jsonImportOpen; formError = ''">
          {{ jsonImportOpen ? 'Hide JSON' : 'Paste JSON' }}
        </button>
      </div>

      <div v-if="jsonImportOpen" class="field">
        <label class="microlabel" for="mcp-json-import">Paste mcpServers JSON</label>
        <textarea id="mcp-json-import" v-model="jsonImportText" rows="4" class="pw-input mcp-textarea"
                  placeholder='{"mcpServers":{"blender":{"command":"uvx","args":["blender-mcp"]}}}'
                  :disabled="formBusy" />
        <div>
          <WsButton type="button" variant="secondary" size="sm" :disabled="formBusy" @click="applyJsonSnippet">
            Apply JSON
          </WsButton>
        </div>
      </div>

      <div class="field">
        <label class="microlabel" for="mcp-form-name">Name</label>
        <WsInput id="mcp-form-name" v-model="form.name"
                 :placeholder="form.transport === 'stdio' ? 'e.g. blender' : 'e.g. my-server'"
                 aria-label="Server name"
                 :disabled="formBusy" @keyup.enter="formDone ? closeForm() : save()" />
      </div>

      <template v-if="form.transport === 'stdio'">
        <div class="field">
          <label class="microlabel" for="mcp-form-cmd">Command</label>
          <WsInput id="mcp-form-cmd" v-model="form.commandLine"
                   placeholder="e.g. uvx blender-mcp"
                   aria-label="Command"
                   :disabled="formBusy" @keyup.enter="formDone ? closeForm() : save()" />
        </div>
        <div class="field">
          <label class="microlabel" for="mcp-form-env">Environment variables <span class="lbl-soft">(optional, KEY=VALUE per line)</span></label>
          <textarea id="mcp-form-env" v-model="form.envText" rows="2" class="pw-input mcp-textarea"
                    placeholder="BLENDER_HOST=localhost&#10;BLENDER_PORT=9876"
                    aria-label="Environment variables" :disabled="formBusy" />
        </div>
        <div class="field">
          <label class="microlabel" for="mcp-form-cwd">Working directory <span class="lbl-soft">(optional)</span></label>
          <WsInput id="mcp-form-cwd" v-model="form.cwd"
                   placeholder="Defaults to workspace folder"
                   aria-label="Working directory"
                   :disabled="formBusy" @keyup.enter="formDone ? closeForm() : save()" />
        </div>
      </template>

      <template v-else>
        <div class="field">
          <label class="microlabel" for="mcp-form-url">URL</label>
          <WsInput id="mcp-form-url" v-model="form.url" placeholder="https://example.com/mcp" aria-label="Server URL"
                   :disabled="formBusy" @keyup.enter="formDone ? closeForm() : save()" />
        </div>
        <div class="field">
          <label class="microlabel" for="mcp-form-bearer">Bearer token <span class="lbl-soft">(optional)</span></label>
          <input id="mcp-form-bearer" v-model="form.bearer" type="password" autocomplete="off" class="pw-input"
                 :placeholder="formMode === 'edit' && original?.hasBearer ? 'Stored — leave blank to keep' : 'Only if the server requires auth'"
                 aria-label="Bearer token" :disabled="formBusy" @keyup.enter="formDone ? closeForm() : save()" />
        </div>
      </template>
      </template>
      <!-- Discovered tools (edit mode): persisted cache + refresh probe -->
      <div v-if="formMode === 'edit'" class="tools-box">
        <div class="tools-head">
          <span class="microlabel">Discovered tools</span>
          <WsIconButton icon="refresh" label="Re-run discovery" small :disabled="formTools.refreshing"
                        @click="refreshFormTools" />
        </div>
        <p v-if="formTools.refreshing" class="field-hint">Contacting the server…</p>
        <p v-else-if="formTools.error" class="form-error">{{ formTools.error }}</p>
        <div v-else-if="formTools.names.length" class="tool-tags">
          <span v-for="t in formTools.names" :key="t" class="tool-tag">{{ t }}</span>
        </div>
        <p v-else class="field-hint">Not discovered yet — hit refresh to contact the server.</p>
        <p v-if="formTools.names.length && formTools.checkedAt" class="field-hint">Checked {{ toolsAge(formTools.checkedAt) }}</p>
      </div>
      <p v-if="formError" class="form-error">{{ formError }}</p>

      <!-- Success feedback: discovered tool names, shown inline after Save & test -->
      <div v-if="formDone" class="done-box">
        <p class="done-title">Saved — {{ formDone.tools.length }} {{ formDone.tools.length === 1 ? 'tool' : 'tools' }} discovered</p>
        <div v-if="formDone.tools.length" class="tool-tags">
          <span v-for="t in formDone.tools" :key="t.name" class="tool-tag done-tag">{{ t.name }}</span>
        </div>
        <p v-else class="field-hint">The server responded but exposes no tools yet.</p>
      </div>

      <p v-if="!formDone" class="field-hint">The connection is tested first; the server is saved only if it responds. The agent picks servers up on its next run.</p>
    </div>
    <template #footer>
      <WsButton v-if="formMode === 'edit'" variant="danger" size="lg" :disabled="formBusy"
                @click="remove(original.name); closeForm()">Remove</WsButton>
      <span class="footer-spacer" />
      <WsButton variant="secondary" size="lg" :disabled="formBusy || !!importingKey" @click="closeForm">
        {{ formMode === 'add' && discovered.length && !customFormOpen ? 'Close' : 'Cancel' }}
      </WsButton>
      <template v-if="formMode === 'edit' || customFormOpen || !discovered.length">
        <WsButton v-if="!formDone" variant="primary" size="lg" :disabled="formBusy" @click="save">
          {{ formBusy ? 'Saving…' : 'Save & test' }}
        </WsButton>
        <WsButton v-else variant="primary" size="lg" @click="closeForm">Done</WsButton>
      </template>
    </template>
  </WsDialog>
</template>

<style scoped>
.led-on { color: var(--ws-primary); }
.led-off { color: var(--ws-muted); }
.mcp-url { font-family: var(--ws-font-mono); font-size: var(--ws-fs-11); }
.test-btn-quiet { color: var(--ws-muted); }
.connect-link {
  flex: none; padding: 2px 2px; cursor: pointer;
  border: 0; background: none; color: var(--ws-primary);
  font-size: var(--ws-fs-12); font-weight: 600; font-family: var(--ws-font-ui);
  transition: color var(--ws-dur-fast) ease;
}
.connect-link:hover:not(:disabled) { text-decoration: underline; }
.connect-link:disabled { opacity: .5; cursor: not-allowed; }

.panel-search {
  width: 100%; background: none; border: 0; outline: none;
  font-size: var(--ws-fs-13); color: var(--ws-ink);
  font-family: var(--ws-font-ui);
}
.panel-search::placeholder { color: var(--ws-muted); }

.dlg-col { display: flex; flex-direction: column; gap: 12px; }
.card-grid { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 10px; }
.card {
  display: flex; flex-direction: column; align-items: flex-start; gap: 4px;
  padding: 12px; text-align: left; cursor: pointer;
  background: none; border: 1px solid var(--ws-border); border-radius: var(--ws-radius-lg);
  font-family: var(--ws-font-ui);
  transition: border-color var(--ws-dur-fast) ease, background var(--ws-dur-fast) ease,
              transform var(--ws-dur-fast) var(--ws-ease-press);
}
.card:hover:not(:disabled) { border-color: var(--ws-primary); background: color-mix(in srgb, var(--ws-primary-light) 30%, transparent); }
.card:active:not(:disabled) { transform: scale(.985); }
.card:disabled { opacity: .5; cursor: not-allowed; }
.card-head { display: flex; align-items: center; gap: 8px; width: 100%; min-width: 0; }
.card-head .led-on { color: var(--ws-primary); }
.card-name { font-size: var(--ws-fs-13); font-weight: 600; color: var(--ws-ink); }
.oauth-chip { flex: none; margin-left: auto; color: color-mix(in srgb, var(--ws-ink) 45%, transparent); font-family: var(--ws-font-ui); }
.card-desc {
  font-size: var(--ws-fs-12); color: var(--ws-muted); line-height: 18px;
  display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden;
}
.src-card {
  display: flex; align-items: center; justify-content: center; gap: 8px;
  height: 40px; cursor: pointer; color: var(--ws-muted);
  background: none; border: 1px dashed var(--ws-border); border-radius: var(--ws-radius-lg);
  font-size: var(--ws-fs-13); font-weight: 500; font-family: var(--ws-font-ui);
  transition: color var(--ws-dur-fast) ease, border-color var(--ws-dur-fast) ease,
              transform var(--ws-dur-fast) var(--ws-ease-press);
}
.src-card:hover { color: var(--ws-ink); border-color: var(--ws-muted); }
.src-card:active { transform: scale(.985); }
.src-card:focus-visible { outline: 2px solid var(--ws-primary); outline-offset: 2px; }

.field { display: flex; flex-direction: column; gap: 4px; }
.microlabel {
  font-size: var(--ws-fs-11); font-weight: 600; color: var(--ws-muted);
  text-transform: uppercase; letter-spacing: .05em;
}
.lbl-soft { color: var(--ws-muted); font-weight: 500; text-transform: none; letter-spacing: 0; }
.pw-input {
  width: 100%; padding: 8px 12px;
  border: 1px solid var(--ws-border); border-radius: var(--ws-radius-md);
  background: var(--ws-surface); color: var(--ws-ink);
  font-size: var(--ws-fs-13); font-family: var(--ws-font-ui);
  transition: border-color var(--ws-dur-fast) ease;
}
.pw-input:focus { border-color: var(--ws-primary); outline: none; }
.pw-input::placeholder { color: var(--ws-muted); }
.pw-input:disabled { background: var(--ws-surface-50); color: var(--ws-muted); }
@media (max-width: 640px) { .pw-input { font-size: var(--ws-fs-16); } }
.field-hint { margin: 0; font-size: var(--ws-fs-12); color: var(--ws-muted); }
.form-error { margin: 0; font-size: var(--ws-fs-12); color: var(--ws-error); }
.tools-box {
  display: flex; flex-direction: column; gap: 6px;
  padding: 10px 12px; border: 1px solid var(--ws-border); border-radius: var(--ws-radius-lg);
}
.tools-head { display: flex; align-items: center; justify-content: space-between; }
.tool-tags { display: flex; flex-wrap: wrap; gap: 4px; }
.tool-tag {
  padding: 1px 6px; border: 1px solid var(--ws-border); border-radius: var(--ws-radius-sm);
  background: var(--ws-code-bg); color: var(--ws-ink);
  font-size: var(--ws-fs-11); font-family: var(--ws-font-mono);
}
/* Success feedback is information, not a celebration. The previous primary-
   tinted (purple) fill was decoration, which the design system reserves for
   signals. Neutral hairline box, same treatment as the discovered-tools box. */
.done-box {
  display: flex; flex-direction: column; gap: 6px;
  padding: 10px 12px; border: 1px solid var(--ws-border); border-radius: var(--ws-radius-lg);
}
.done-title { margin: 0; font-size: var(--ws-fs-12); font-weight: 500; color: var(--ws-ink); }
.done-tag { background: var(--ws-surface); }
.footer-spacer { flex: 1; }
.dialog-sub { display: block; margin-top: 1px; font-size: var(--ws-fs-11); font-weight: 400; color: var(--ws-muted); }
.transport-row { display: flex; align-items: center; justify-content: space-between; gap: 8px; }
.segmented {
  display: inline-flex; padding: 2px; gap: 2px;
  border: 1px solid var(--ws-border); border-radius: var(--ws-radius-md);
  background: var(--ws-surface-50);
}
.seg-btn {
  padding: 4px 10px; border: 0; border-radius: var(--ws-radius-sm); cursor: pointer;
  background: none; color: var(--ws-muted);
  font-size: var(--ws-fs-12); font-weight: 500; font-family: var(--ws-font-ui);
  transition: background var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease;
}
.seg-btn.active { background: var(--ws-surface); color: var(--ws-ink); box-shadow: 0 1px 2px rgba(0,0,0,.08); }
.seg-btn:disabled { opacity: .5; cursor: not-allowed; }
.mcp-textarea { font-family: var(--ws-font-mono); font-size: var(--ws-fs-12); resize: vertical; line-height: 1.45; }
.discover-section { display: flex; flex-direction: column; gap: 6px; }
.discover-head { display: flex; align-items: center; justify-content: space-between; }
.discover-list {
  list-style: none; margin: 0; padding: 0;
  display: flex; flex-direction: column; gap: 6px;
  max-height: 240px; overflow-y: auto;
}
.discover-row {
  display: flex; align-items: center; justify-content: space-between; gap: 10px;
  padding: 8px 10px; border: 1px solid var(--ws-border); border-radius: var(--ws-radius-md);
  background: var(--ws-surface);
}
.discover-info { min-width: 0; flex: 1; display: flex; flex-direction: column; gap: 2px; }
.discover-top { display: flex; align-items: center; gap: 6px; }
.discover-name { font-size: var(--ws-fs-13); font-weight: 600; color: var(--ws-ink); }
.discover-desc { margin: 0; font-size: var(--ws-fs-11); color: var(--ws-muted); line-height: 1.35; }
.discover-added { font-size: var(--ws-fs-11); font-weight: 600; color: var(--ws-muted); padding: 0 4px; }
.discover-dot { width: 7px; height: 7px; border-radius: 999px; flex: none; }
.dot--running { background: var(--ws-success, #22c55e); }
.dot--imported { background: var(--ws-primary); }
.dot--installed { background: var(--ws-primary); opacity: .7; }
.dot--available { background: var(--ws-muted); opacity: .45; }
</style>
