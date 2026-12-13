// Google Picker — the file handover that makes `drive.file` usable.
//
// With the non-sensitive drive.file scope (the only scope set that avoids
// Google's "unverified app" interstitial) our app can touch ONLY files it
// created itself. The Picker is the sanctioned way to widen that: the user
// picks files from their own Drive, and THAT act grants this app per-file
// access. Google documents drive.file + Picker as the intended pairing.
//
// Everything here is client-side: the server hands us a short-lived access
// token for the org's connected Google account (it never persists one), plus
// the Picker API key and the Cloud project number.

const GAPI_SRC = 'https://apis.google.com/js/api.js';

let loaderPromise = null;

/** Loads the Google API loader once and resolves when `google.picker` exists. */
function loadPickerLibrary() {
  if (window.google?.picker) return Promise.resolve();
  if (loaderPromise) return loaderPromise;

  loaderPromise = new Promise((resolve, reject) => {
    const finish = () => {
      if (!window.gapi) return reject(new Error('Google API loader did not initialise'));
      window.gapi.load('picker', {
        callback: () => resolve(),
        onerror: () => reject(new Error('Failed to load the Google Picker library')),
        timeout: 15000,
        ontimeout: () => reject(new Error('Timed out loading the Google Picker')),
      });
    };

    if (window.gapi) return finish();

    const existing = document.querySelector(`script[src="${GAPI_SRC}"]`);
    if (existing) {
      existing.addEventListener('load', finish, { once: true });
      existing.addEventListener('error', () => reject(new Error('Could not reach apis.google.com')), { once: true });
      return;
    }

    const script = document.createElement('script');
    script.src = GAPI_SRC;
    script.async = true;
    script.defer = true;
    script.addEventListener('load', finish, { once: true });
    script.addEventListener('error', () => reject(new Error('Could not reach apis.google.com')), { once: true });
    document.head.appendChild(script);
  });

  // A failed load must be retryable — never cache the rejection.
  loaderPromise = loaderPromise.catch((e) => { loaderPromise = null; throw e; });
  return loaderPromise;
}

/**
 * Opens the Picker and resolves with the chosen files.
 *
 * @param {object} opts
 * @param {string} opts.accessToken  Google access token for the connected account.
 * @param {string} opts.apiKey       Picker API key (GoogleOAuth:PickerApiKey).
 * @param {string} opts.appId        Cloud project number (GoogleOAuth:PickerAppId).
 * @param {string[]} [opts.mimeTypes] Restrict to these MIME types; omit for any file.
 * @param {boolean} [opts.multi]     Allow selecting several files (default true).
 * @returns {Promise<Array<{id:string,name:string,mimeType:string}>>}
 *          Empty array when the user cancels.
 */
export async function openGooglePicker({ accessToken, apiKey, appId, mimeTypes, multi = true }) {
  if (!accessToken) throw new Error('No Google access token — reconnect Google first.');
  if (!apiKey || !appId) throw new Error('Google Picker is not configured on the server.');

  await loadPickerLibrary();

  return new Promise((resolve, reject) => {
    let settled = false;
    const done = (files) => { if (!settled) { settled = true; resolve(files); } };

    let builder = new window.google.picker.PickerBuilder()
      .setOAuthToken(accessToken)
      .setDeveloperKey(apiKey)
      .setAppId(appId)
      .setCallback((data) => {
        // The Picker reports cancel through ACTION_CANCEL; anything else is a
        // selection (or an error payload we surface as an empty result).
        if (data?.action === window.google.picker.Action.PICKED) {
          done((data.docs || []).map((d) => ({
            id: d.id,
            name: d.name || '',
            mimeType: d.mimeType || '',
          })));
        } else if (data?.action === window.google.picker.Action.CANCEL) {
          done([]);
        }
      });

    if (multi) builder = builder.enableFeature(window.google.picker.Feature.MULTISELECT_ENABLED);

    if (mimeTypes?.length) {
      // DocsView is the only view that accepts a MIME filter.
      const view = new window.google.picker.DocsView()
        .setIncludeFolders(false)
        .setSelectFolderEnabled(false);
      if (mimeTypes.length === 1) view.setMimeTypes(mimeTypes[0]);
      else view.setMimeTypes(mimeTypes.join(','));
      builder = builder.addView(view);
    } else {
      builder = builder.addView(window.google.picker.ViewId.DOCS);
    }

    try {
      builder.build().setVisible(true);
    } catch (e) {
      reject(new Error(`Could not open the Google Picker: ${e?.message || e}`));
    }
  });
}

/** Well-known MIME types the connectors care about. */
export const PICKER_MIME = {
  spreadsheet: 'application/vnd.google-apps.spreadsheet',
  folder: 'application/vnd.google-apps.folder',
  document: 'application/vnd.google-apps.document',
};
