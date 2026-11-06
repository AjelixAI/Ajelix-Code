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
import { useToast } from 'primevue/usetoast';
import { useConfirm } from 'primevue/useconfirm';
import { api, ApiError, ApiUnauthorized, friendlyError } from '../utils/api.js';
import { usePanelFeed } from '../composables/usePanelFeed.js';
import { openGooglePicker, PICKER_MIME } from '../utils/googlePicker.js';
import { WsChip, WsDialog, WsIcon, WsIconButton, WsInput, WsButton } from '../ui/index.js';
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
const emit = defineEmits(['preview', 'editai']);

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
    (s.url || '').toLowerCase().includes(q));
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
const DEFAULT_CATEGORY = 'Other';
const hostedGroups = computed(() => {
  const rows = hostedFiltered.value;
  const order = categoryOrder.value;
  const map = new Map();
  for (const h of rows) {
    const c = h.category || DEFAULT_CATEGORY;
    if (!map.has(c)) map.set(c, []);
    map.get(c).push(h);
  }
  return [...map.entries()]
    .sort((a, b) => {
      const ia = order.indexOf(a[0]); const ib = order.indexOf(b[0]);
      return (ia === -1 ? order.length : ia) - (ib === -1 ? order.length : ib);
    })
    .map(([category, servers]) => ({ category, servers }));
});
const categoryOrder = ref([]);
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

async function disconnectConnector(h) {
  if (busyHosted.value) return;
  busyHosted.value = h.key;
  try {
    await api(`/api/connections/oauth/${h.connectionType}`, { method: 'DELETE' });
    // Provider-level: clear connected on EVERY row of this type, then force
    // reload for server truth (the TTL gate would swallow a plain loadHosted()).
    hosted.value.forEach(r => { if (r.connectionType === h.connectionType) r.connected = false; });
    hostedFeed.scheduleRefresh();
    toast.add({ severity: 'info', summary: `${h.name} disconnected`, detail: 'The Google account and its stored token were removed', life: 4000 });
  } catch (e) {
    toast.add({ severity: 'error', summary: 'Disconnect failed', detail: String(e?.message || e), life: 5000 });
  } finally {
    busyHosted.value = '';
  }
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
    if (Array.isArray(rows?.categoryOrder)) categoryOrder.value = rows.categoryOrder;
    return rows;
  },
});
const loading = serversFeed.loading;
const error = serversFeed.error;
// Exposed load = the servers feed (the externally-called contract); a local
// wrapper so template Retry binds to the same function.
function load(opts) { return serversFeed.load(opts); }
function loadHosted(opts) { return hostedFeed.load(opts); }

function shortUrl(raw) {
  try {
    const u = new URL(raw);
    const path = u.pathname.replace(/\/+$/, '');
    return u.host + (path && path !== '/' ? path : '');
  } catch { return raw; }
}

// ── Row: Test ──
async function testServer(name) {
  const s = servers.value.find(x => x.name === name);
  if (!s || busy.value) return;
  busy.value = name;
  try {
    // The stable id selects the stored row even across a rename, so the server
    // can use its bearer and persist the discovered tool definitions.
    const body = { ...(s.id ? { id: s.id } : {}), name, url: s.url };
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
        const updated = servers.value.filter(s => s.name !== name);
        await api('/api/mcp/servers', { method: 'PUT', body: { servers: saveable(updated) } });
        window.dispatchEvent(new CustomEvent('aj:mcp-changed'));
        servers.value = updated;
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
const form = ref({ name: '', url: '', bearer: '' });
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
    const body = {
      ...(original.value.id ? { id: original.value.id } : {}),
      name: original.value.name,
      url: form.value.url.trim(),
    };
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
const galleryOpen = ref(false);
// Official servers NOT yet enabled (enabled ones already sit in "Your
// servers" via the /mcp/servers listing).
const galleryRows = computed(() => hostedFiltered.value.filter(h => !h.enabled));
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

async function addHostedFromGallery(h) {
  if (busyHosted.value) return;
  if (h.requiresConnection && !h.connected) {
    // The connection OAuth is the prerequisite — open it straight from the
    // card (the old panel row's Connect affordance, relocated).
    connectConnector(h);
    return;
  }
  await toggleHosted(h);   // existing enable path: discovers tools, lands in Your servers
  if (h.enabled) galleryOpen.value = false;
}

// "Add server" for everyone, but members cannot complete it. Telling them WHY
// up front is better than letting them fill a form that 403s on save.
function startAdd() {
  if (!canManage.value) {
    toast.add({
      severity: 'info',
      summary: 'Ask your administrator',
      detail: 'Adding or removing an MCP server changes what every agent in your organization can reach. Contact your company administration to request it.',
      life: 7000,
    });
    return;
  }
  galleryOpen.value = true;
}

function openForm() {
  formMode.value = 'add';
  original.value = null;
  form.value = { name: '', url: '', bearer: '' };
  formError.value = '';
  formDone.value = null;
  formOpen.value = true;
}
function openEdit(s) {
  formMode.value = 'edit';
  original.value = { id: s.id, name: s.name, hasBearer: !!s.hasBearer };
  form.value = { name: s.name, url: s.url, bearer: '' };
  formError.value = '';
  formDone.value = null;
  formTools.value = { names: Array.isArray(s.tools) ? s.tools : [], checkedAt: s.toolsCheckedAt || null, refreshing: false, error: '' };
  formOpen.value = true;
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
  const url = form.value.url.trim();
  const token = form.value.bearer.trim();
  const editing = formMode.value === 'edit';
  const keepsBearer = !!token || (editing && !!original.value?.hasBearer);

  formBusy.value = true;
  formDone.value = null;
  let persisted = false;
  try {
    let updated;
    if (editing) {
      updated = servers.value.map(s => (original.value?.id ? s.id === original.value.id : s.name === original.value.name)
        ? { ...(s.id ? { id: s.id } : {}), name, url }
        : s);
    } else {
      updated = [...servers.value, { name, url }];
    }
    const putServers = saveable(updated);
    if (token) putServers.find(s => s.name === name).bearer = token;
    await api('/api/mcp/servers', { method: 'PUT', body: { servers: putServers } });
    persisted = true;

    const entry = updated.find(s => s.name === name);
    if (entry) entry.hasBearer = keepsBearer;
    servers.value = updated;
    window.dispatchEvent(new CustomEvent('aj:mcp-changed'));

    const testBody = { ...(entry?.id ? { id: entry.id } : {}), name, url };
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
    <template v-else>
      <!-- Scope is stated, not implied: servers belong to ONE workspace, so a
           user switching workspaces must understand why the list changed. -->
      <div class="section-label" title="MCP servers are connected per workspace. Switching workspace shows a different set.">
        Servers in this workspace
      </div>
      <ul class="rows">
        <li v-for="s in filteredServers" :key="s.id || s.name" class="row-item">
          <div class="row-main" :class="{ 'row-static': s.hosted }" role="button" tabindex="0"
               :aria-label="`${s.hosted ? 'Hosted server' : 'Edit MCP server'} ${s.displayName || s.name}`"
               @click="!s.hosted && openEdit(s)"
               @keydown.enter="!s.hosted && openEdit(s)" @keydown.space.prevent="!s.hosted && openEdit(s)">
            <span class="row-leading">
              <WsIcon name="server" :size="14" :class="s.tools?.length ? 'led-on' : 'led-off'" />
            </span>
            <span class="row-body">
              <span class="row-title-row">
                <span class="row-title ws-truncate">{{ s.displayName || s.name }}</span>
              </span>
              <span v-if="s.tools?.length" class="row-desc">
                {{ s.tools.length === 1 ? '1 tool' : `${s.tools.length} tools` }}<span v-if="s.toolsCheckedAt" :title="new Date(s.toolsCheckedAt).toLocaleString()"> · {{ toolsAge(s.toolsCheckedAt) }}</span>
              </span>
              <span v-else-if="!s.hosted" class="row-desc ws-truncate" :title="s.url">{{ shortUrl(s.url) }}</span>
            </span>
            <!-- External rows: Test chip (discovers tools; edit/remove in the
                 dialog). Hosted rows: hover trash (confirm) removes the server
                 from Your servers — re-add any time from the gallery. Unconnected
                 connectors get the Connect link. -->
            <template v-if="!s.hosted">
              <button type="button" class="test-chip" :class="{ 'test-chip-quiet': s.tools?.length }"
                      :disabled="busy === s.name" @click.stop="testServer(s.name)">
                {{ busy === s.name ? 'Testing…' : (s.tools?.length ? 'Re-test' : 'Test') }}
              </button>
            </template>
            <template v-else-if="hostedEntryOf(s.name)">
              <!-- Connector rows carry BOTH controls: Connect (setup, while the
                   Google account is missing) AND the trash (remove is always
                   reachable — never gated behind finishing OAuth first). -->
              <button v-if="hostedEntryOf(s.name).requiresConnection && !hostedEntryOf(s.name).connected"
                      type="button" class="connect-link"
                      :disabled="busyHosted === s.name"
                      :title="`Connect ${hostedEntryOf(s.name).connectionType === 'google' ? 'Google' : hostedEntryOf(s.name).connectionType} to use this server`"
                      @click.stop="connectConnector(hostedEntryOf(s.name))">
                Connect
              </button>
              <!-- Files: the drive.file handover. Visible only once connected —
                   picking a file grants per-file access the agent can then use. -->
              <button v-else-if="hostedEntryOf(s.name).requiresConnection && hostedEntryOf(s.name).connected && canManage"
                      type="button" class="connect-link"
                      :disabled="pickerBusy === s.name"
                      :title="`Choose ${s.name} files the agent may open`"
                      @click.stop="openPicker(hostedEntryOf(s.name))">
                {{ pickerBusy === s.name ? 'Opening…' : 'Files' }}
              </button>
              <!-- Members see the list but never the destructive control. -->
              <WsIconButton v-if="canManage" icon="trash" label="Remove" danger
                            class="act-reveal" :disabled="busyHosted === s.name"
                            @click.stop="removeHosted(s)" />
            </template>
          </div>
        </li>
      </ul>
    </template>
  </WsPanel>

  <!-- Add server: the gallery (agent-gallery pattern). Official hosted
       servers as cards — click enables (copy lands in Your servers, tools
       discovered); connector cards open the OAuth. Custom = the dashed
       quiet default that opens the existing add form. -->
  <WsDialog :open="galleryOpen" width="640px" @close="galleryOpen = false">
    <template #title>
      <span>Add server</span>
      <span class="dialog-sub">Enable a hosted server or connect your own</span>
    </template>
    <div class="dlg-col">
      <div class="card-grid">
        <button v-for="h in galleryRows" :key="h.key" type="button"
                :disabled="busyHosted === h.key"
                class="card"
                @click="addHostedFromGallery(h)">
          <span class="card-head">
            <WsIcon name="server" :size="14" :class="h.requiresConnection && !h.connected ? 'led-off' : 'led-on'" />
            <span class="card-name ws-truncate">{{ h.name }}</span>
            <WsChip v-if="h.requiresConnection && !h.connected" title="OAuth connection required" class="oauth-chip">OAuth</WsChip>
          </span>
          <span class="card-desc">{{ h.description || 'Hosted MCP server — tools discovered on enable.' }}</span>
        </button>
      </div>
      <button type="button" class="src-card" @click="galleryOpen = false; openForm()">
        <WsIcon name="plus" :size="14" />
        Connect a custom MCP server
      </button>
    </div>
  </WsDialog>

  <!-- Picked files: what the agent may open on this connection. Removing a row
       drops it from the list; the Google-side grant is per-file and remains
       until the connection is disconnected. -->
  <WsDialog :open="pickedOpen" width="480px" @close="pickedOpen = false">
    <template #title>
      <span>Files the agent can open</span>
      <span class="dialog-sub">Picked from the connected Google account</span>
    </template>
    <div class="dlg-col">
      <ul v-if="pickedFiles.length" class="rows">
        <li v-for="f in pickedFiles" :key="f.id" class="row-item">
          <div class="row-main row-static">
            <span class="row-body">
              <span class="row-title-row">
                <span class="row-title ws-truncate">{{ f.name || f.id }}</span>
              </span>
              <span class="row-desc ws-truncate">{{ f.mimeType }}</span>
            </span>
            <WsIconButton icon="trash" label="Remove" danger
                          class="act-reveal" @click.stop="removePicked(f)" />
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

  <!-- Add / edit server: name + url + optional bearer token. "Save & test"
       PUTs the full updated list, then discovers tools with the stored bearer. -->
  <WsDialog :open="formOpen" :dismissible="!formBusy" width="384px"
            @close="!formBusy && (formOpen = false)">
    <template #title>{{ formMode === 'edit' ? 'Edit MCP server' : 'Add MCP server' }}</template>
    <div class="dlg-col">
      <div class="field">
        <label class="microlabel" for="mcp-form-name">Name</label>
        <WsInput id="mcp-form-name" v-model="form.name" placeholder="e.g. context7" aria-label="Server name"
                 :disabled="formBusy" @keyup.enter="formDone ? closeForm() : save()" />
      </div>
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
      <WsButton variant="secondary" size="lg" :disabled="formBusy" @click="closeForm">Cancel</WsButton>
      <WsButton v-if="!formDone" variant="primary" size="lg" :disabled="formBusy" @click="save">
        {{ formBusy ? 'Saving…' : 'Save & test' }}
      </WsButton>
      <WsButton v-else variant="primary" size="lg" @click="closeForm">Done</WsButton>
    </template>
  </WsDialog>
</template>

<style scoped>
/* Rows: WsRow anatomy inlined (multi-line rows), token measures. */
.section-label {
  padding: 10px 16px 4px;
  font-size: var(--ws-fs-11); font-weight: 600; color: var(--ws-muted);
  text-transform: uppercase; letter-spacing: .05em;
}
.rows { list-style: none; margin: 0; padding: 2px 8px 12px; display: flex; flex-direction: column; gap: 2px; }
.row-item { border-radius: var(--ws-radius-md); }
.row-main {
  display: flex; align-items: flex-start; gap: 10px;
  min-height: 38px; padding: 6px 8px;
  border-radius: var(--ws-radius-md);
  color: var(--ws-muted); text-align: left; width: 100%;
  transition: background var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease;
}
.row-main:not(.row-static) { cursor: pointer; }
.row-main:not(.row-static):hover, .row-main:focus-visible { background: var(--ws-surface-50); color: var(--ws-ink); }
.row-main:focus-visible { outline: 2px solid var(--ws-primary); outline-offset: -2px; }
.row-leading { flex: none; padding-top: 2px; display: inline-grid; place-items: center; }
.led-on { color: var(--ws-primary); }
.led-off { color: var(--ws-muted); }
.row-body { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 1px; }
.row-title-row { display: flex; align-items: center; gap: 6px; min-width: 0; }
.row-title { font-size: var(--ws-fs-13); font-weight: 500; color: var(--ws-ink); min-width: 0; }
.row-desc { font-size: var(--ws-fs-12); color: var(--ws-muted); font-variant-numeric: tabular-nums; }
.test-chip {
  flex: none; align-self: center; padding: 3px 8px; cursor: pointer;
  border: 1px solid var(--ws-border); border-radius: var(--ws-radius-md);
  background: none; color: var(--ws-ink);
  font-size: var(--ws-fs-12); font-weight: 500; font-family: var(--ws-font-ui);
  transition: background var(--ws-dur-fast) ease, color var(--ws-dur-fast) ease, border-color var(--ws-dur-fast) ease;
}
.test-chip:hover:not(:disabled) { background: color-mix(in srgb, var(--ws-primary-light) 45%, transparent); color: var(--ws-primary); border-color: color-mix(in srgb, var(--ws-primary) 35%, var(--ws-border)); }
.test-chip-quiet { color: var(--ws-muted); }
.test-chip:disabled { opacity: .5; cursor: not-allowed; }
.connect-link {
  flex: none; align-self: center; padding: 2px 2px; cursor: pointer;
  border: 0; background: none; color: var(--ws-primary);
  font-size: var(--ws-fs-12); font-weight: 600; font-family: var(--ws-font-ui);
  transition: color var(--ws-dur-fast) ease;
}
.connect-link:hover:not(:disabled) { text-decoration: underline; }
.connect-link:disabled { opacity: .5; cursor: not-allowed; }
@media (hover: hover) {
  .act-reveal { opacity: 0; }
  .row-item:hover .act-reveal, .row-item:focus-within .act-reveal { opacity: 1; }
}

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
</style>
