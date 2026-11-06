use crate::approvals::ApprovalBroker;
use crate::auth::AuthManager;
use crate::engine_host::EngineHost;
use crate::error::Result;
use crate::mcp::McpService;
use crate::products::ProductStore;
use crate::secrets::KeyringSecrets;
use crate::storage::Storage;
use crate::workspace::Workspace;
use std::path::PathBuf;
use std::sync::Arc;

pub struct AppState {
    pub storage: Arc<Storage>,
    pub products: ProductStore,
    pub workspace: Arc<Workspace>,
    pub approvals: ApprovalBroker,
    pub mcp: McpService,
    pub auth: Arc<AuthManager>,
    pub engine: EngineHost,
}

impl AppState {
    pub fn new(data_dir: PathBuf) -> Result<Self> {
        let storage = Arc::new(Storage::new(data_dir)?);
        let products = ProductStore::new(storage.clone());
        let workspace = Arc::new(Workspace::new(storage.clone()));
        let mcp = McpService::new(Arc::new(KeyringSecrets));
        let auth = Arc::new(AuthManager::new(storage.root().to_path_buf()));
        let approvals = ApprovalBroker::default();
        let engine = EngineHost::new(
            storage.clone(),
            products.clone(),
            workspace.clone(),
            approvals.clone(),
            mcp.clone(),
            auth.clone(),
        );
        Ok(Self {
            storage,
            products,
            workspace,
            approvals,
            mcp,
            auth,
            engine,
        })
    }
}
