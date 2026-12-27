use super::{now, sessions};
use crate::{dashboard, hub::Hub, tools::Gateway};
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
    gateway: Gateway,
    sessions: Arc<sessions::Store>,
}

impl Handler {
    pub(super) fn new(hub: Hub, sessions: Arc<sessions::Store>) -> Self {
        Self {
            gateway: Gateway {
                hub,
                session: Uuid::new_v4(),
            },
            sessions,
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

// Attribute a batch to each integration once, without inspecting tool arguments.
fn targets(name: &str, args: Option<&rmcp::model::JsonObject>) -> Vec<(String, String)> {
    use crate::tools::{server_name, split_name};
    let mut operation = safe(name);
    let mut prefixes = std::collections::BTreeSet::new();
    if let Some(args) = args {
        let field = |key: &str| args.get(key).and_then(|v| v.as_str());
        match name {
            "call" => {
                if let Some((prefix, tool)) = field("tool").and_then(|s| split_name(s).ok()) {
                    prefixes.insert(prefix);
                    operation = safe(tool);
                }
            }
            "get_tools" => {
                if let Some(prefix) = field("prefix").and_then(|s| server_name(s).ok()) {
                    prefixes.insert(prefix);
                }
                for key in ["prefix", "tools"] {
                    if let Some(items) = args.get(key).and_then(|v| v.as_array()) {
                        for value in items.iter().filter_map(|v| v.as_str()) {
                            let prefix = if key == "tools" {
                                split_name(value).map(|p| p.0)
                            } else {
                                server_name(value)
                            };
                            if let Ok(prefix) = prefix {
                                prefixes.insert(prefix);
                                if prefixes.len() >= 1024 {
                                    break;
                                }
                            }
                        }
                    }
                }
            }
            "add_integration" | "get_integration" | "edit_integration" | "delete_integration"
            | "reload_integration" => {
                if let Some(server) = field("server").and_then(|s| server_name(s).ok()) {
                    prefixes.insert(server);
                }
            }
            _ => {}
        }
    }
    if prefixes.is_empty() {
        prefixes.insert("");
    }
    prefixes
        .into_iter()
        .map(|prefix| (prefix.to_owned(), operation.to_owned()))
        .collect()
}

type Context = RequestContext<RoleServer>;
impl ServerHandler for Handler {
    fn get_info(&self) -> ServerConfig {
        self.gateway.get_info()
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
        let result = self.gateway.initialize(params, ctx).await;
        op.end(result.is_err());
        result
    }
    async fn discover(&self, ctx: Context) -> Result<DiscoverResult, ErrorData> {
        if !dashboard::active() {
            eprintln!("{} server/discover", now());
        }
        let op = dashboard::begin("server/discover");
        let result = self.gateway.discover(ctx).await;
        op.end(result.is_err());
        result
    }
    async fn ping(&self, ctx: Context) -> Result<(), ErrorData> {
        if !dashboard::active() {
            eprintln!("{} ping", now());
        }
        let op = dashboard::begin("ping");
        let result = self.gateway.ping(ctx).await;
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
        self.gateway.on_cancelled(n, ctx).await
    }
    async fn list_tools(
        &self,
        p: Option<PaginatedRequestParams>,
        ctx: Context,
    ) -> Result<ListToolsResult, ErrorData> {
        if !dashboard::active() {
            eprintln!("{} tools/list", now());
        }
        let op = dashboard::begin("tools/list");
        let result = self.gateway.list_tools(p, ctx).await;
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
        let label = {
            let name = params.name.as_ref();
            let target = match name {
                "call" => "tool",
                "get_tools" => "prefix",
                _ => "server",
            };
            let target = params
                .arguments
                .as_ref()
                .and_then(|a| a.get(target))
                .and_then(|v| v.as_str())
                .map(safe)
                .unwrap_or("");
            format!("{} {}", safe(name), target).trim_end().to_owned()
        };
        let tool = label
            .strip_prefix("call ")
            .unwrap_or_else(|| safe(params.name.as_ref()))
            .to_owned();
        let op =
            dashboard::begin_targets(|| targets(params.name.as_ref(), params.arguments.as_ref()));
        if tool != "logs" {
            crate::diagnostics::request(id, &tool, &params);
        }
        if !dashboard::active() {
            eprintln!("{} #{id} BEGIN {label}", now());
        }
        // Only session-based requests have an ID validated by rmcp. Reuse it
        // as the upstream state handle, including after a session restore.
        let session = context
            .protocol_version()
            .filter(|v| v.has_initialize())
            .and_then(|_| context.extensions.get::<axum::http::request::Parts>())
            .and_then(|p| p.headers.get("mcp-session-id"))
            .and_then(|id| id.to_str().ok())
            .and_then(|id| Uuid::parse_str(id).ok());
        let gateway = Gateway {
            hub: self.gateway.hub.clone(),
            session: session.unwrap_or(self.gateway.session),
        };
        let result = gateway.call_tool(params, context).await;
        if let Some(id) = session {
            self.sessions.touch(&id.to_string()).await;
        }
        let state = match &result {
            Err(_) => "ERROR",
            Ok(CallToolResponse::Complete(r)) if r.is_error == Some(true) => "ERROR",
            _ => "OK",
        };
        op.end(state == "ERROR");
        if tool != "logs" {
            crate::diagnostics::record(
                serde_json::json!({"event":"response","id":id,"tool":tool,"isError":state=="ERROR","durationMs":start.elapsed().as_millis()}),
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
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn integration_and_operation_labels() {
        let labels = |name: &str, args: Value| targets(name, args.as_object());
        let key = |p: &str, op: &str| (p.to_owned(), op.to_owned());
        assert_eq!(
            labels(
                "call",
                json!({"tool":"a.run.extra","arguments":{"server":"private"}})
            ),
            [key("a", "run.extra")]
        );
        assert_eq!(
            labels("get_tools", json!({"prefix":"a"})),
            [key("a", "get_tools")]
        );
        for args in [
            json!({"prefix":["a","b","a"]}),
            json!({"tools":["a.one","b.two","a.two"]}),
        ] {
            assert_eq!(
                labels("get_tools", args),
                [key("a", "get_tools"), key("b", "get_tools")]
            );
        }
        for name in [
            "add_integration",
            "get_integration",
            "edit_integration",
            "delete_integration",
            "reload_integration",
        ] {
            assert_eq!(labels(name, json!({"server":"x-y"})), [key("x-y", name)]);
        }
        for (name, args) in [
            ("get_tools", json!({})),
            ("reload_integration", json!({"all":true})),
            ("logs", json!({"tool":"x.y"})),
            ("call", json!({"tool":"invalid"})),
        ] {
            assert_eq!(labels(name, args), [key("", name)]);
        }
    }
}
