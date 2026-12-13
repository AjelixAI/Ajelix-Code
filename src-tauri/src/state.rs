use crate::auth::AuthManager;
use crate::engine_host::EngineHost;
use crate::error::Result;
use crate::mcp::McpService;
use crate::products::ProductStore;
use crate::secrets::KeyringSecrets;
use crate::storage::Storage;
use crate::workspace::FileTree;
use std::path::PathBuf;
use std::sync::Arc;

pub struct AppState {
    pub storage: Arc<Storage>,
    pub products: ProductStore,
    pub workspace: Arc<FileTree>,
    pub mcp: McpService,
    pub auth: Arc<AuthManager>,
    pub engine: EngineHost,
    /// The one live dictation socket. Dictation is per-window and singular: a
    /// second start replaces the first, so a leaked session cannot hold a tenant
    /// slot open.
    pub speech: tokio::sync::Mutex<Option<crate::speech::SpeechSession>>,
}

impl AppState {
    pub fn new(data_dir: PathBuf) -> Result<Self> {
        let storage = Arc::new(Storage::new(data_dir)?);
        let products = ProductStore::new(storage.clone());
        let workspace = Arc::new(FileTree::new(storage.clone()));
        let mcp = McpService::new(Arc::new(KeyringSecrets));
        let auth = Arc::new(AuthManager::new(storage.root().to_path_buf()));
        let engine = EngineHost::new(
            storage.clone(),
            products.clone(),
            workspace.clone(),
            mcp.clone(),
            auth.clone(),
        );
        Ok(Self {
            storage,
            products,
            workspace,
            mcp,
            auth,
            engine,
            speech: tokio::sync::Mutex::new(None),
        })
    }
}
