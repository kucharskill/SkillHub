use crate::{catalog, hub::Hub};
use reqwest::Method;
use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, JsonObject,
        ListToolsResult, PaginatedRequestParams, ProtocolVersion, ServerCapabilities, ServerConfig,
        Tool, ToolAnnotations,
    },
    service::RequestContext,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::time::timeout;
use uuid::Uuid;

fn reply_timeout() -> Duration {
    Duration::from_millis(crate::hub::timeout_ms("MCPHUB_STDIO_REPLY_TIMEOUT_MS", 7_400_000).into())
}

pub struct Gateway {
    pub hub: Hub,
    pub session: Uuid,
}

#[derive(Deserialize)]
struct Target {
    server: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Query {
    Prefix(Prefixes),
    Tools(Vec<String>),
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Prefixes {
    One(String),
    Many(Vec<String>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Invocation {
    tool: String,
    #[serde(default)]
    arguments: JsonObject,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Registration {
    server: String,
    config: JsonObject,
}

fn parse<T: serde::de::DeserializeOwned>(arguments: Option<JsonObject>) -> Result<T, String> {
    serde_json::from_value(Value::Object(arguments.unwrap_or_default()))
        .map_err(|error| error.to_string())
}

pub(crate) fn server_name(name: &str) -> Result<&str, String> {
    if name.len() <= 80
        && name
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
    {
        return Ok(name);
    }
    Err("Use a server name of up to 80 ASCII letters, digits, hyphens or underscores".into())
}

pub(crate) fn tool(
    name: impl Into<std::borrow::Cow<'static, str>>,
    desc: impl Into<String>,
    properties: Value,
    required: &[&str],
) -> Tool {
    Tool::new(name, desc.into(), Arc::new(json!({
        "type": "object", "properties": properties, "required": required, "additionalProperties": false
    }).as_object().expect("tool schema object").clone()))
}

pub(crate) fn split_name(name: &str) -> Result<(&str, &str), String> {
    let (prefix, tool) = name
        .split_once('.')
        .filter(|(_, t)| !t.is_empty())
        .ok_or("Use prefix.tool")?;
    Ok((server_name(prefix)?, tool))
}

fn numbered(lines: Vec<String>) -> String {
    let count = lines.len();
    lines
        .into_iter()
        .enumerate()
        .map(|(i, line)| format!("[{:02}] {line}", count - i))
        .collect::<Vec<_>>()
        .join("\n")
}

fn summary(name: &str, description: &str) -> String {
    let desc = description.split_whitespace().collect::<Vec<_>>().join(" ");
    if desc.is_empty() {
        format!("`{name}`")
    } else {
        format!("`{name}`: {desc}")
    }
}

fn text(message: String) -> CallToolResponse {
    CallToolResponse::Complete(CallToolResult::success(vec![ContentBlock::text(message)]))
}

enum Inventory {
    Server,
    Discovery,
    Directory,
}

impl Gateway {
    fn inventory(&self, view: Inventory) -> String {
        let Ok(servers) = self.hub.profile.servers() else {
            return "Cannot read integration prefixes.".into();
        };
        let mut servers: Vec<_> = servers.into_iter().collect();
        self.hub.usage.sort(&mut servers, None, |s| &s.0);
        let count = servers.len();
        if !matches!(view, Inventory::Directory) {
            let names = servers
                .iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let list = if names.is_empty() {
                String::new()
            } else {
                format!(": {names}")
            };
            let updated = jiff::Timestamp::now();
            if matches!(view, Inventory::Server) {
                return format!(
                    "get_tools({{}}) lists all {count} integrations{list}. Updated {updated:.0}"
                );
            }
            let mut description =
                format!("Available integrations ({count}){list}. Updated {updated:.0}\n\n");
            if let Some((prefix, config)) = servers.into_iter().next() {
                let example = json!({"prefix":prefix});
                description.push_str(&format!(
                    "get_tools({example}) lists tools and descriptions.\n"
                ));
                // Only use the leading integration's existing snapshot. Never wake a server for examples.
                let mut tools = crate::profile::catalog_key(&prefix, config)
                    .ok()
                    .and_then(|key| catalog::snapshot(&self.hub, &key))
                    .unwrap_or_default();
                self.hub
                    .usage
                    .sort(&mut tools, Some(&prefix), |t| t.name.as_ref());
                if let Some(tool) = tools.first() {
                    let example = json!({"tools":[format!("{prefix}.{}",tool.name)]});
                    description.push_str(&format!("get_tools({example}) returns input schemas.\n"));
                } else {
                    description.push_str(
                        "Pass selected prefix.name strings in tools to get input schemas.\n",
                    );
                }
            }
            description.push_str("get_tools({}) lists all integrations and descriptions.\n\nUse known prefixes directly. Multiple prefixes and tools are supported as arrays. Request schemas only for selected tools before calling them.");
            return description;
        }
        let lines = servers
            .into_iter()
            .map(|(name, config)| {
                summary(&name, config["description"].as_str().unwrap_or_default())
            })
            .collect();
        format!(
            "Available integration prefixes ({count})\n{}",
            numbered(lines)
        )
    }

    fn modern(context: &RequestContext<RoleServer>) -> bool {
        context
            .protocol_version()
            .is_some_and(|v| !v.has_initialize())
    }

    fn definitions(&self, context: &RequestContext<RoleServer>) -> Vec<Tool> {
        let server = json!({"type":"string","description":"Integration name"});
        let mut description = self.inventory(Inventory::Discovery);
        if Self::modern(context) {
            description.push_str(" For targeted schemas read response.structuredContent.tools.");
        }
        let names = json!({"type":"array","minItems":1,"items":{"type":"string","minLength":1}});
        let mut discovery = tool(
            "get_tools",
            description,
            json!({
                "prefix":{"anyOf":[server,names]},
                "tools":names
            }),
            &[],
        )
        .with_annotations(ToolAnnotations::new().read_only(true));
        Arc::make_mut(&mut discovery.input_schema)
            .insert("not".into(), json!({"required":["prefix","tools"]}));
        let mut reload=tool("reload_integration","Pass server to reload one integration and rerun its optional startup command. Only on explicit request, pass all=true alone to restart MCPHub for the entire profile. This interrupts active MCP operations and clears tool catalogs. On-demand integrations stay lazy.", json!({"server":server,"all":{"type":"boolean","const":true}}),&[]).with_annotations(ToolAnnotations::new().destructive(true));
        Arc::make_mut(&mut reload.input_schema).insert(
            "oneOf".into(),
            json!([{"required":["server"]},{"required":["all"]}]),
        );
        vec![
            discovery,
            tool("call",r#"Run a tool by its full name (prefix.name). Before the first call, retrieve its input schema using get_tools({"tools":["prefix.name"]}). Reuse known schemas."#,json!({"tool":{"type":"string"},"arguments":{"type":"object"}}),&["tool"]),
            tool("add_integration","Register an MCPHub server using its native config (command and args or url, optional env, headers and options).",json!({"server":server,"config":crate::startup::schema()}),&["server","config"]),
            tool("get_integration","Read MCPHub config (including optional instructions and startup) and status. May contain secrets.",json!({"server":server}),&["server"]).with_annotations(ToolAnnotations::new().read_only(true)),
            tool("edit_integration","PUT full native MCPHub config. Start from get_integration and preserve hiddenValues for unchanged secrets.",json!({"server":server,"config":crate::startup::schema()}),&["server","config"]).with_annotations(ToolAnnotations::new().destructive(true)),
            reload,
            tool("delete_integration", "Remove a registered integration from this hub profile.",
                json!({"server":server}), &["server"])
                .with_annotations(ToolAnnotations::new().destructive(true)),
            tool("logs","Recent launcher events across this profile, newest first. For the last day use hours=24. Pass nextBefore as before for older events.",json!({"prefix":{"type":"string","description":"Exact integration prefix"},"tool":{"type":"string","description":"Exact prefix.name"},"limit":{"type":"integer","minimum":1,"maximum":100,"default":10},"hours":{"type":"integer","minimum":1,"maximum":24},"before":{"type":"string"}}),&[]).with_annotations(ToolAnnotations::new().read_only(true)),
        ]
    }

    async fn discover(
        &self,
        query: Query,
        context: &RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, String> {
        let (prefixes, requested) = match query {
            Query::Prefix(Prefixes::One(p)) => (vec![p], vec![]),
            Query::Prefix(Prefixes::Many(ps)) => (ps, vec![]),
            Query::Tools(names) => {
                let mut ps = Vec::new();
                for name in &names {
                    let (prefix, _) = split_name(name)?;
                    if !ps.iter().any(|p| p == prefix) {
                        ps.push(prefix.to_owned());
                    }
                }
                (ps, names)
            }
        };
        if prefixes.is_empty() {
            return Err("Provide at least one prefix or tool name".into());
        }
        let mut pending = tokio::task::JoinSet::new();
        let mut catalogs = std::collections::BTreeMap::new();
        let enabled = self.hub.profile.servers().map_err(|e| e.to_string())?;
        for prefix in &prefixes {
            if !enabled.contains_key(server_name(prefix)?) {
                return Err(format!("Missing or disabled integration: {prefix}"));
            }
            if catalogs.insert(prefix.clone(), Vec::new()).is_some() {
                return Err("Duplicate prefix".into());
            }
        }
        for prefix in catalogs.keys().cloned() {
            let hub = self.hub.clone();
            let session = self.session;
            pending.spawn(async move {
                let result = async {
                    if hub.jobs.recover(&prefix).await? {
                        return catalog::reload(&hub, session, &prefix)
                            .await
                            .map(|tools| (tools, "live"));
                    }
                    catalog::get(hub, session, prefix.clone()).await
                }
                .await;
                (prefix, result)
            });
        }
        let mut sources = serde_json::Map::new();
        while let Some(done) = pending.join_next().await {
            let (prefix, result) = done.map_err(|_| "Catalog lookup stopped")?;
            let (mut entries, source) = result.map_err(|e| format!("{prefix}: {e}"))?;
            self.hub
                .usage
                .sort(&mut entries, Some(&prefix), |t| t.name.as_ref());
            for t in &mut entries {
                t.name = format!("{prefix}.{}", t.name).into();
            }
            sources.insert(prefix.clone(), json!(source));
            catalogs.insert(prefix, entries);
        }
        let source = if prefixes.len() == 1 {
            sources.remove(&prefixes[0]).unwrap()
        } else {
            Value::Object(sources)
        };
        // Read profile guidance separately from the cached upstream tool definitions.
        let mut instructions = serde_json::Map::new();
        let mut guidance = String::new();
        for p in &prefixes {
            if let Some(note) = enabled
                .get(p)
                .and_then(|cfg| cfg["instructions"].as_str())
                .map(str::trim)
                .filter(|v| !v.is_empty())
            {
                instructions.insert(p.clone(), json!(note));
                guidance.push_str(&format!("Instructions ({p}): {note}\n"));
            }
        }
        if requested.is_empty() {
            let entries = prefixes.iter().flat_map(|p| &catalogs[p]);
            let hint = entries.clone().next().map_or_else(String::new, |first| {
                let example = json!({"tools": [first.name]});
                format!("Input schemas omitted. Before first use, request selected schemas via get_tools({example}).\n")
            });
            let lines: Vec<_> = entries
                .map(|t| summary(&t.name, t.description.as_deref().unwrap_or_default()))
                .collect();
            return Ok(text(format!(
                "{guidance}Tools ({}, {})\n{hint}{}",
                lines.len(),
                source
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| source.to_string()),
                numbered(lines)
            )));
        }
        let mut tools = Vec::new();
        for name in requested {
            let (prefix, _) = split_name(&name)?;
            let t = catalogs[prefix]
                .iter()
                .find(|t| t.name == name)
                .ok_or_else(|| format!("{name} is absent from the returned catalog"))?;
            tools.push(t);
        }
        let mut catalog = json!({"callWith":"call","catalogSource":source,"tools":tools});
        let result = if Self::modern(context) {
            let names = tools.iter().map(|t| t.name.as_ref()).collect::<Vec<&str>>();
            let summary = format!(
                "{guidance}Tools ({}): {}. Read response.structuredContent.tools for descriptions and inputSchema. Pass entry.name as tool in call.",
                names.len(),
                names.join(", ")
            );
            let mut result = CallToolResult::success(vec![ContentBlock::text(summary)]);
            result.structured_content = Some(catalog);
            result
        } else {
            if !instructions.is_empty() {
                catalog["instructions"] = Value::Object(instructions);
            }
            CallToolResult::structured(catalog)
        };
        Ok(CallToolResponse::Complete(result))
    }
    async fn dispatch(
        &self,
        params: CallToolRequestParams,
        context: &RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, String> {
        // Keep profile mutations and their process changes in the same order.
        let _admin = match params.name.as_ref() {
            "add_integration" | "edit_integration" | "delete_integration"
            | "reload_integration" => Some(self.hub.admin.lock().await),
            _ => None,
        };
        match params.name.as_ref() {
            "logs" => crate::diagnostics::read(parse(params.arguments)?)
                .await
                .map(text),
            "get_tools" => {
                if params.arguments.as_ref().is_none_or(JsonObject::is_empty) {
                    return Ok(text(self.inventory(Inventory::Directory)));
                }
                self.discover(parse(params.arguments)?, context).await
            }
            "call" => {
                let invocation: Invocation = parse(params.arguments)?;
                let (server, name) = split_name(&invocation.tool)?;
                let (key, server_count) = self
                    .hub
                    .profile
                    .catalog_context(server)
                    .map_err(|e| e.to_string())?;
                self.hub.ready().await?;
                if self.hub.jobs.recover(server).await? {
                    catalog::reload(&self.hub, self.session, server).await?;
                }
                let client = timeout(
                    catalog::HTTP_TIMEOUT,
                    catalog::connect(&self.hub, self.session, server),
                )
                .await
                .map_err(|_| "Timed out connecting to the selected MCP endpoint".to_owned())??;
                let mut request = CallToolRequestParams::new(name.to_owned())
                    .with_arguments(invocation.arguments);
                request.input_responses = params.input_responses;
                request.request_state = params.request_state;
                let mut response = timeout(reply_timeout(), client.peer().call_tool_once(request))
                    .await
                    .map_err(|_| {
                        "Backend tool response timed out. The outcome is unknown.".to_owned()
                    })?
                    .map_err(|_| {
                        "MCPHub did not return a tool result. The outcome is unknown.".to_owned()
                    })?;
                if let CallToolResponse::Complete(result) = &mut response
                    && result.is_error == Some(true)
                    && result
                        .content
                        .iter()
                        .filter_map(|block| block.as_text())
                        .any(|block| {
                            let message = block.text.to_ascii_lowercase();
                            [
                                "invalid arguments",
                                "invalid params",
                                "missing required argument",
                                "input validation error",
                            ]
                            .iter()
                            .any(|marker| message.contains(marker))
                        })
                    && let Some(tool) = catalog::snapshot(&self.hub, &key)
                        .and_then(|tools| tools.into_iter().find(|t| t.name == name))
                {
                    result.content.push(ContentBlock::text(format!(
                        "Last known inputSchema for {}: {}",
                        invocation.tool,
                        json!(tool.input_schema)
                    )));
                }
                if matches!(&response,CallToolResponse::Complete(r) if r.is_error != Some(true)) {
                    let count = self.hub.usage.tool_count(&key, || {
                        catalog::snapshot(&self.hub, &key)
                            .map(|v| v.len())
                            .unwrap_or_default()
                    });
                    self.hub.usage.record(server, name, server_count, count);
                }
                Ok(response)
            }
            "get_integration" => {
                let target: Target = parse(params.arguments)?;
                let server = server_name(&target.server)?;
                self.hub.ready().await?;
                let mut reply = self
                    .hub
                    .api(
                        Method::GET,
                        &format!("/api/servers/{server}"),
                        None,
                        catalog::HTTP_TIMEOUT,
                    )
                    .await?;
                let data = reply["data"].as_object_mut().ok_or("Missing server data")?;
                data.retain(|key, _| matches!(key.as_str(), "name" | "status" | "config"));
                Ok(CallToolResponse::Complete(CallToolResult::structured(
                    reply["data"].take(),
                )))
            }
            "add_integration" | "edit_integration" => {
                let input: Registration = parse(params.arguments)?;
                let server = server_name(&input.server)?;
                let config = Value::Object(input.config);
                crate::startup::validate(&config)?;
                let (method, path, body, status) = if params.name == "add_integration" {
                    (
                        Method::POST,
                        "/api/servers".to_owned(),
                        json!({"name":server,"config":config}),
                        "added",
                    )
                } else {
                    (
                        Method::PUT,
                        format!("/api/servers/{server}"),
                        json!({"config":config}),
                        "edited",
                    )
                };
                self.hub.ready().await?;
                self.hub
                    .api(method, &path, Some(body), catalog::HTTP_TIMEOUT)
                    .await?;
                let result = self.registration_result(server, status).await;
                self.hub.profile.backup().await;
                result
            }
            "reload_integration" => {
                let args = params.arguments.unwrap_or_default();
                if args.len() != 1 {
                    return Err("Provide server or all=true, never both".into());
                }
                if args.get("all") == Some(&Value::Bool(true)) {
                    return Ok(CallToolResponse::Complete(CallToolResult::structured({
                        self.hub.jobs.all(&self.hub.profile).await?;
                        self.hub.restart().await?
                    })));
                }
                let target: Target = parse(Some(args))?;
                let server = server_name(&target.server)?;
                let config = self
                    .hub
                    .profile
                    .servers()
                    .map_err(|e| e.to_string())?
                    .remove(server)
                    .ok_or("Missing or disabled integration")?;
                self.hub.jobs.apply(server, &config, true).await?;
                let tools = catalog::reload(&self.hub, self.session, server).await?;
                self.change_result(server, "reloaded", tools.len())
            }
            "delete_integration" => {
                let target: Target = parse(params.arguments)?;
                let server = server_name(&target.server)?;
                self.hub.ready().await?;
                self.hub
                    .api(
                        Method::DELETE,
                        &format!("/api/servers/{server}"),
                        None,
                        catalog::HTTP_TIMEOUT,
                    )
                    .await?;
                self.hub.profile.backup().await;
                self.hub.jobs.apply(server, &Value::Null, false).await?;
                Ok(CallToolResponse::Complete(CallToolResult::structured(
                    json!({"server":server,"status":"removed","directory":self.inventory(Inventory::Directory)}),
                )))
            }
            _ => Err("Unknown or unavailable MCPHubLauncher tool".into()),
        }
    }

    async fn registration_result(
        &self,
        server: &str,
        status: &str,
    ) -> Result<CallToolResponse, String> {
        let config = self
            .hub
            .profile
            .servers()
            .map_err(|e| e.to_string())?
            .remove(server);
        let started = self
            .hub
            .jobs
            .apply(server, config.as_ref().unwrap_or(&Value::Null), false)
            .await
            .map_err(|e| format!("{server} was {status}, startup failed: {e}"))?;
        if config.is_none() {
            return Ok(CallToolResponse::Complete(CallToolResult::structured(
                json!({"server":server,"status":status,"enabled":false}),
            )));
        }
        let tools = if started {
            catalog::reload(&self.hub, self.session, server).await?
        } else {
            catalog::verify_change(&self.hub, self.session, server, status).await?
        };
        self.change_result(server, status, tools.len())
    }

    fn change_result(
        &self,
        server: &str,
        status: &str,
        count: usize,
    ) -> Result<CallToolResponse, String> {
        Ok(CallToolResponse::Complete(CallToolResult::structured(
            json!({
                "server":server,"status":status,"liveTools":count,"directory":self.inventory(Inventory::Directory)
            }),
        )))
    }
}

impl ServerHandler for Gateway {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_protocol_version(ProtocolVersion::LATEST)
            .with_instructions(self.inventory(Inventory::Server))
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(self.definitions(&context)))
    }

    async fn call_tool(
        &self,
        params: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let result = tokio::select! {
            result = self.dispatch(params, &context) => result,
            _ = context.ct.cancelled() => Err("Request cancelled by the client".into()),
        };
        Ok(result.unwrap_or_else(|error| {
            CallToolResponse::Complete(CallToolResult::error(vec![ContentBlock::text(error)]))
        }))
    }
}
