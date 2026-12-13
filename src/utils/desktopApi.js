/**
 * Typed direct-invoke client for native Tauri desktop commands.
 *
 * Prefer these direct IPC wrappers over the legacy `/api/...` fetch router
 * in `api.js` so JS <-> Rust contracts stay explicit, greppable, and free
 * of regex URL dispatch overhead.
 */
import { invoke } from '@tauri-apps/api/core';

// ── Auth & Providers ──
export const authStatus = () => invoke('auth_status');
export const authSignIn = () => invoke('auth_sign_in');
export const authSignOut = () => invoke('auth_sign_out');

export const getProviderConfig = () => invoke('provider_config_get');
export const saveProviderConfig = (config) => invoke('provider_config_save', { config });
export const testProviderConfig = (config) => invoke('provider_config_test', { config });

// ── Permissions ──
export const getShellApprovalMode = (projectId) =>
  invoke('shell_approval_mode', { projectId });
export const setShellApprovalMode = (projectId, mode) =>
  invoke('shell_approval_mode_set', { projectId, mode });

// ── App Info & Diagnostics ──
export const getAppVersion = () => invoke('app_version');
export const getDiagnosticsPath = () => invoke('diagnostics_path');
export const getDiagnosticsTail = (lines = 300) => invoke('diagnostics_tail', { lines });
export const revealDiagnostics = () => invoke('diagnostics_reveal');

// ── OS Integration ──
export const openExternalUrl = (url) => invoke('open_external_url', { url });
export const importWorkspacePaths = (projectId, targetDir, sourcePaths) =>
  invoke('fs_import_paths', { projectId, targetDir, sourcePaths });
