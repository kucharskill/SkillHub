use crate::registry::{Category, Registry, Skill};
use crate::store::Store;
use rmcp::{ErrorData, RoleServer, ServerHandler, model::*, service::RequestContext};
use serde_json::{Value, json};
use std::sync::Arc;

fn tool(name: &str, description: &str, schema: Value) -> Tool {
    Tool::new(
        name.to_owned(),
        description.to_owned(),
        Arc::new(schema.as_object().unwrap().clone()),
    )
}
fn tools(reg: &Registry) -> Vec<Tool> {
    let empty = json!({"type":"object","properties":{},"additionalProperties":false});
    let id = json!({"type":"object","properties":{"id":{"type":"string"}},"required":["id"],"additionalProperties":false});
    let uri = json!({"type":"object","properties":{"uri":{"type":"string"}},"required":["uri"],"additionalProperties":false});
    let mut list = vec![
        tool(
            "agent_install",
            "Register an existing absolute Markdown file path and refresh only the managed Skill Hub section.",
            json!({"type":"object","properties":{"path":{"type":"string"}},"required":["path"],"additionalProperties":false}),
        ),
        tool(
            "update",
            "Sync all sources or filter by skill or category. Refresh registered agent files.",
            json!({"type":"object","properties":{"skill":{"type":"string"},"category":{"type":"string"}},"maxProperties":1,"additionalProperties":false}),
        ),
        tool(
            "logs",
            "Read recent Skill Hub diagnostics.",
            json!(schemars::schema_for!(crate::diagnostics::Query)),
        ),
        tool(
            "skills_catalog",
            "List category links and aliases by priority. Pass category for guidance and descriptions or skill for the full guide.",
            json!({"type":"object","properties":{"skill":{"type":"string"},"category":{"type":"string"}},"maxProperties":1,"additionalProperties":false}),
        ),
        tool(
            "skills_read",
            "Read a Markdown file by full skill://skillhub/ URI. Follow returned references using their full URIs.",
            uri,
        ),
        tool(
            "get_skill",
            "Get a configured skill by alias, including hidden skills.",
            id.clone(),
        ),
        tool(
            "delete_skill",
            "Remove the skill registration. Keep its source files.",
            id.clone(),
        ),
        tool(
            "delete_category",
            "Clear category settings. Assigned skills keep the category with default settings.",
            id.clone(),
        ),
    ];
    let mut skill = json!(schemars::schema_for!(Skill));
    list.push(tool(
        "add_skill",
        "Register a skill. Its category is inferred automatically.",
        skill.clone(),
    ));
    skill["required"] = json!(["id"]);
    list.push(tool(
        "edit_skill",
        "Change selected fields of an existing skill by alias.",
        skill,
    ));
    let mut category = json!(schemars::schema_for!(Category));
    category["properties"]["id"] = json!({"type":"string"});
    category["required"] = json!(["id"]);
    list.push(tool(
        "add_category",
        "Define an empty category with optional settings.",
        category.clone(),
    ));
    list.push(tool(
        "edit_category",
        "Override settings on a declared or inferred category. Use null to clear a field.",
        category,
    ));
    for (key, view) in reg.views() {
        if view.tool {
            list.push(tool(
                &format!("skills_for_{key}"),
                &format!(
                    "Discover skills and user preferences for {}. {}",
                    view.name, view.description
                ),
                empty.clone(),
            ))
        }
    }
    list
}
fn warnings(mut message: String, agents: &Value) -> String {
    if let Some(error) = agents["error"].as_str() {
        message.push_str(&format!("\nAgent refresh failed: {error}"))
    }
    if let Some(items) = agents["warnings"].as_array() {
        for w in items {
            message.push_str(&format!(
                "\nWarning: {}: {}",
                w["path"].as_str().unwrap_or_default(),
                w["error"].as_str().unwrap_or_default()
            ))
        }
    }
    message
}

fn update_message(report: Value) -> Result<String, String> {
    let mut updated = 0;
    let mut local = 0;
    let mut errors = vec![];
    for item in report["sources"].as_array().unwrap() {
        match item["status"].as_str() {
            Some("published") => updated += 1,
            Some("local") => local += 1,
            Some("failed") => errors.push(format!(
                "Failed {}: {}",
                item["skills"],
                item["error"].as_str().unwrap_or_default()
            )),
            _ => (),
        }
    }
    let mut text = match updated {
        0 if errors.is_empty() => "Up to date.".into(),
        0 => String::new(),
        _ => format!(
            "{updated} source{} updated, {local} local.",
            if updated == 1 { "" } else { "s" }
        ),
    };
    if !errors.is_empty() {
        if !text.is_empty() {
            text.push('\n')
        }
        text.push_str(&errors.join("\n"));
        return Err(warnings(text, &report["agents"]));
    }
    Ok(warnings(text, &report["agents"]))
}

impl Store {
    fn dispatch(&self, name: &str, args: Value) -> Result<(String, bool), String> {
        let (raw, reg) = if matches!(name, "agent_install" | "update") {
            self.load()?
        } else {
            self.catalog()?
        };
        let views = reg.views();
        let fields = args.as_object().unwrap();
        let id = args["id"].as_str().unwrap_or_default();
        let category = |key: &str, dynamic: bool| -> Result<String, String> {
            let v = views
                .get(key)
                .filter(|v| !dynamic || v.tool)
                .ok_or("Unknown or disabled category")?;
            let mut md = format!("# {}\n\n{}", v.name, v.description);
            if let Some(guide) = v.markdown {
                md.push_str(&format!("\n\n{guide}"))
            }
            if !v.skills.is_empty() {
                md.push_str("\n\n## Skills\n")
            }
            for s in &v.skills {
                let item = s.listing(self);
                md.push_str(&format!(
                    "\n- [{}](skill://skillhub/{}/SKILL.md) [{}]",
                    s.id,
                    s.id,
                    s.priority.label()
                ));
                if let Some(desc) = item["description"].as_str() {
                    md.push_str(&format!(" {desc}"))
                }
            }
            Ok(md)
        };
        let read = |alias: &str, path: &str| -> Result<String, String> {
            if !crate::registry::valid_path(path) {
                return Err("Invalid Markdown path".into());
            }
            let s = reg
                .skills
                .iter()
                .find(|s| s.id == alias)
                .ok_or("Unknown skill")?;
            if let Some((mut md, refs)) = crate::sync::document(self, s, path) {
                if let Some(links) = refs.as_object().filter(|r| !r.is_empty()) {
                    md.push_str("\n\n## Skill Hub references\n");
                    for (label, uri) in links {
                        md.push_str(&format!(
                            "\n- [{}](<{}>)",
                            label.replace('[', "\\[").replace(']', "\\]"),
                            uri.as_str().unwrap()
                        ));
                    }
                }
                return Ok(md);
            }
            s.read(self, path).ok_or_else(|| {
                "File unavailable. The skill must be local or already published.".into()
            })
        };
        let result = match name {
            "skills_catalog" => match fields.len() {
                0 => crate::agents::summary(&reg),
                1 if args["category"].is_string() => {
                    category(args["category"].as_str().unwrap(), false)?
                }
                1 if args["skill"].is_string() => {
                    read(args["skill"].as_str().unwrap(), "SKILL.md")?
                }
                _ => return Err("Pass either category or skill, or no arguments.".into()),
            },
            "skills_read" if fields.len() == 1 => {
                let (alias, path) = args["uri"]
                    .as_str()
                    .and_then(|s| s.strip_prefix("skill://skillhub/"))
                    .and_then(|s| s.split_once('/'))
                    .ok_or("Invalid skill URI")?;
                if alias == "categories"
                    && let Some(key) = path
                        .strip_suffix(".md")
                        .filter(|k| crate::registry::valid_id(k))
                {
                    category(key, false)?
                } else {
                    read(alias, path)?
                }
            }
            "agent_install" if fields.len() == 1 => {
                let r = self.agents(Some(args["path"].as_str().ok_or("Missing path")?))?;
                warnings(
                    if r["installed"] == true {
                        "Installed."
                    } else {
                        "Already installed."
                    }
                    .into(),
                    &r,
                )
            }
            "update" => update_message(self.update(args, false)?)?,
            "get_skill" => raw["skills"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["id"] == id)
                .ok_or("Unknown skill")?
                .to_string(),
            "add_skill" | "edit_skill" | "delete_skill" | "add_category" | "edit_category"
            | "delete_category" => {
                let (action, kind) = name.split_once('_').unwrap();
                let verb = match action {
                    "add" => "Added",
                    "edit" => "Updated",
                    _ => "Removed",
                };
                let uri = if kind == "category" {
                    format!("skill://skillhub/categories/{id}.md")
                } else {
                    format!("skill://skillhub/{id}/SKILL.md")
                };
                let inferred =
                    name == "delete_category" && reg.skills.iter().any(|s| s.category == id);
                let r = self.change(name, args)?;
                let msg = if inferred {
                    format!("Removed settings for {uri}. Category still in use.")
                } else {
                    format!("{verb} {uri}")
                };
                return Ok((warnings(msg, &r["agents"]), true));
            }
            _ if fields.is_empty() => category(
                name.strip_prefix("skills_for_").ok_or("Unknown tool")?,
                true,
            )?,
            _ => return Err("Unknown tool or invalid arguments".into()),
        };
        Ok((result, false))
    }
}
impl ServerHandler for Store {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().enable_tool_list_changed().build())
            .with_server_info(Implementation::new("skillhub",env!("CARGO_PKG_VERSION")))
            .with_instructions("Use the available summary first. Open skills_for_<category> or skills_catalog with category for guidance. Read a known skill via skills_catalog with skill. Pass full skill://skillhub/ URIs to skills_read. Call skills_catalog without arguments only when you need the summary.")
    }
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let store = self.clone();
        let (_, reg) = tokio::task::spawn_blocking(move || store.catalog())
            .await
            .map_err(|e| ErrorData::internal_error(e.to_string(), None))?
            .map_err(|e| ErrorData::internal_error(e, None))?;
        Ok(ListToolsResult::with_all_items(tools(&reg)))
    }
    async fn call_tool(
        &self,
        p: CallToolRequestParams,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let args = Value::Object(p.arguments.unwrap_or_default());
        if p.name == "logs" {
            let q = serde_json::from_value(args)
                .map_err(|e| ErrorData::invalid_params(e.to_string(), None))?;
            return Ok(CallToolResponse::Complete(
                match crate::diagnostics::read(q).await {
                    Ok(s) => CallToolResult::success(vec![ContentBlock::text(s)]),
                    Err(e) => CallToolResult::error(vec![ContentBlock::text(e)]),
                },
            ));
        }
        let store = self.clone();
        let result = tokio::task::spawn_blocking(move || store.dispatch(&p.name, args))
            .await
            .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
        let reply = match result {
            Ok((value, changed)) => {
                if changed {
                    let _ = ctx.peer.notify_tool_list_changed().await;
                }
                CallToolResult::success(vec![ContentBlock::text(value)])
            }
            Err(message) => CallToolResult::error(vec![ContentBlock::text(message)]),
        };
        Ok(CallToolResponse::Complete(reply))
    }
}
