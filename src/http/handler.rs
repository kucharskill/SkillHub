use super::{now, sessions};
use crate::{dashboard, hub::Hub};
use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    model::{
        CallToolRequestParams, CallToolResponse, CancelledNotificationParam, DiscoverResult,
        InitializeRequestParams, InitializeResult, ListToolsResult, PaginatedRequestParams,
        ServerConfig,
    },
    service::{NotificationContext, RequestContext},
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};
use uuid::Uuid;
pub(super) struct Handler {
    changes: std::sync::OnceLock<tokio::task::JoinHandle<()>>,
    hub: Hub,
    sessions: Arc<sessions::Store>,
}

impl Handler {
    pub(super) fn new(hub: Hub, sessions: Arc<sessions::Store>) -> Self {
        Self {
            hub,
            sessions,
            changes: Default::default(),
        }
    }
}

impl Drop for Handler {
    fn drop(&mut self) {
        if let Some(task) = self.changes.get() {
            task.abort();
        }
    }
}

static SEQUENCE: AtomicU64 = AtomicU64::new(1);

fn safe(name: &str) -> &str {
    if name.len() <= 160
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"/._-".contains(&c))
    {
        name
    } else {
        "?"
    }
}

type Context = RequestContext<RoleServer>;
impl ServerHandler for Handler {
    fn get_info(&self) -> ServerConfig {
        self.hub.profile.store.get_info()
    }
    async fn initialize(
        &self,
        params: InitializeRequestParams,
        ctx: Context,
    ) -> Result<InitializeResult, ErrorData> {
        if !dashboard::active() {
            eprintln!("{} initialize", now());
        }
        let op = dashboard::begin("initialize");
        let result = self.hub.profile.store.initialize(params, ctx).await;
        op.end(result.is_err());
        result
    }
    async fn discover(&self, ctx: Context) -> Result<DiscoverResult, ErrorData> {
        if !dashboard::active() {
            eprintln!("{} server/discover", now());
        }
        let op = dashboard::begin("server/discover");
        let result = self.hub.profile.store.discover(ctx).await;
        op.end(result.is_err());
        result
    }
    async fn ping(&self, ctx: Context) -> Result<(), ErrorData> {
        if !dashboard::active() {
            eprintln!("{} ping", now());
        }
        let op = dashboard::begin("ping");
        let result = self.hub.profile.store.ping(ctx).await;
        op.end(result.is_err());
        result
    }
    async fn on_cancelled(
        &self,
        n: CancelledNotificationParam,
        ctx: NotificationContext<RoleServer>,
    ) {
        if dashboard::active() {
            dashboard::event("notifications/cancelled", false)
        } else {
            eprintln!("{} notifications/cancelled", now());
        }
        self.hub.profile.store.on_cancelled(n, ctx).await
    }
    async fn list_tools(
        &self,
        p: Option<PaginatedRequestParams>,
        ctx: Context,
    ) -> Result<ListToolsResult, ErrorData> {
        if !dashboard::active() {
            eprintln!("{} tools/list", now());
        }
        self.changes.get_or_init(|| {
            let mut changes = self.hub.profile.store.runtime.changes.subscribe();
            let peer = ctx.peer.clone();
            tokio::spawn(async move {
                while changes.changed().await.is_ok() {
                    if peer.notify_tool_list_changed().await.is_err() {
                        break;
                    }
                }
            })
        });
        let op = dashboard::begin("tools/list");
        let result = self.hub.profile.store.list_tools(p, ctx).await;
        op.end(result.is_err());
        result
    }
    async fn call_tool(
        &self,
        params: CallToolRequestParams,
        context: Context,
    ) -> Result<CallToolResponse, ErrorData> {
        let id = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let start = Instant::now();

        let tool = safe(&params.name).to_owned();
        let mut group = String::new();
        let mut operation = tool.clone();
        let args = params.arguments.as_ref();
        let arg = |k: &str| args.and_then(|m| m.get(k)).and_then(|v| v.as_str());
        let mut alias = None;
        if tool == "skills_read" {
            if let Some((id, path)) = arg("uri")
                .and_then(|s| s.strip_prefix("skill://skillhub/"))
                .and_then(|s| s.split_once('/'))
            {
                if id == "categories"
                    && let Some(key) = path
                        .strip_suffix(".md")
                        .filter(|k| crate::registry::valid_id(k))
                {
                    group = key.to_owned()
                } else {
                    alias = Some((id, path.to_owned()))
                }
            }
        } else if tool == "skills_catalog" {
            if let Some(id) = arg("category") {
                group = safe(id).to_owned()
            }
            alias = arg("skill").map(crate::sync::sections::shortcut)
        } else if let Some(id) = tool.strip_prefix("skills_for_") {
            group = id.to_owned()
        }
        if let Some((id, path)) = alias
            && let Ok((_, reg)) = self.hub.profile.store.catalog()
            && let Some(s) = reg.skills.iter().find(|s| s.id == id)
        {
            group = reg
                .parent_category(s)
                .map_or_else(|| s.key().to_owned(), |p| p.key().to_owned());
            operation = crate::sync::sections::relative(id, &path)
        }
        let label = format!("{group} {operation}");
        let op = dashboard::begin_targets(|| [(group.clone(), operation.clone())]);
        if tool != "logs" {
            crate::diagnostics::record(
                serde_json::json!({"event":"request","id":id,"method":"tools/call","tool":tool,"category":group}),
            );
        }
        if !dashboard::active() {
            eprintln!("{} #{id} BEGIN {label}", now());
        }
        let session = context
            .protocol_version()
            .filter(|v| v.has_initialize())
            .and_then(|_| context.extensions.get::<axum::http::request::Parts>())
            .and_then(|p| p.headers.get("mcp-session-id"))
            .and_then(|id| id.to_str().ok())
            .and_then(|id| Uuid::parse_str(id).ok());
        let result = self.hub.profile.store.call_tool(params, context).await;
        if let Some(id) = session {
            self.sessions.touch(&id.to_string()).await;
        }
        let state = match &result {
            Err(_) => "ERROR",
            Ok(CallToolResponse::Complete(r)) if r.is_error == Some(true) => "ERROR",
            _ => "OK",
        };
        op.end(state == "ERROR");
        if state == "OK" {
            self.hub.usage.record(&group, &operation, 0, 0);
        }
        if tool != "logs" {
            crate::diagnostics::record(
                serde_json::json!({"event":"response","category":group,"id":id,"tool":tool,"isError":state=="ERROR","durationMs":start.elapsed().as_millis()}),
            );
        }
        if !dashboard::active() {
            eprintln!(
                "{} #{id} {state} {label} {}ms",
                now(),
                start.elapsed().as_millis()
            );
        }
        result
    }
}
