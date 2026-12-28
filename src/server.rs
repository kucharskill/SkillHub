use crate::registry::{Registry, Skill};
use crate::reply::{Reply, render};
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
fn tools(reg: &Registry, store: &Store) -> Vec<Tool> {
    let empty = json!({"type":"object","properties":{},"additionalProperties":false});
    let id = json!({"type":"object","properties":{"id":{"type":"string"}},"required":["id"],"additionalProperties":false});
    let mut list = vec![
        tool(
            "agent_install",
            "Register an existing absolute Markdown file path and refresh only the managed Skill Hub section.",
            json!({"type":"object","properties":{"path":{"type":"string"}},"required":["path"],"additionalProperties":false}),
        ),
        tool(
            "agent_skills_install",
            "Register an existing agent skills folder by absolute path, for example C:/Users/me/.codex/skills, and copy every visible Skill Hub skill there as <skill>/SKILL.md. Skill Hub then keeps its copies current and removes copies of unlisted or deleted skills. Other skills in the folder stay unchanged.",
            json!({"type":"object","properties":{"path":{"type":"string"}},"required":["path"],"additionalProperties":false}),
        ),
        tool(
            "update",
            "Sync all sources or filter by skill or category. Refresh registered agent files and skill folders.",
            json!({"type":"object","properties":{"skill":{"type":"string"},"category":{"type":"string"}},"maxProperties":1,"additionalProperties":false}),
        ),
        tool(
            "logs",
            "Read recent Skill Hub diagnostics.",
            json!(schemars::schema_for!(crate::diagnostics::Query)),
        ),
        tool(
            "skills_read",
            "Read a category, skill or linked file. Omit path for the catalog summary. Pass a short path (documents.md, wordcraft.md#toc, demo/references/guide.md) or a full skill://skillhub/ URI verbatim, including ../ segments. #toc opens contents, #slug a section and no fragment the full document. For large guides, process results programmatically when available (e.g. Code Mode) or read sections individually.",
            json!({"type":"object","properties":{"path":{"type":"string","minLength":1}},"additionalProperties":false}),
        ),
        tool(
            "get_skill",
            "Get a configured skill by alias, including unlisted skills.",
            id.clone(),
        ),
        tool(
            "delete_skill",
            "Remove the skill registration. Keep its source files.",
            id.clone(),
        ),
        tool(
            "delete_category",
            "Remove the category. Its children remain registered.",
            id.clone(),
        ),
    ];
    let skill = json!(schemars::schema_for!(Skill));
    list.push(tool(
        "add_skill",
        "Register a skill or category. Publish skills by adding their IDs to category children. Omit source for inline Markdown or a group of children.",
        skill.clone(),
    ));
    let mut category = skill.clone();
    list.push(tool(
        "edit_skill",
        "Change selected fields of an existing skill by alias.",
        skill,
    ));

    category["properties"]
        .as_object_mut()
        .unwrap()
        .remove("type");
    list.push(tool(
        "add_category",
        "Register a category with optional Markdown and child IDs.",
        category.clone(),
    ));
    list.push(tool(
        "edit_category",
        "Edit a category and its direct children. Use null to clear a field.",
        category,
    ));
    for (key, view) in reg.views() {
        if view.tool {
            list.push(tool(
                &format!("skills_for_{key}"),
                &format!(
                    "Discover skills and user preferences for {}. {} Pass listed paths or URIs to skills_read.",
                    view.name, view.node.summary(store)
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
    fn dispatch(&self, name: &str, args: Value) -> Result<Reply, String> {
        let (raw, reg) = if matches!(name, "agent_install" | "agent_skills_install" | "update") {
            self.load()?
        } else {
            self.catalog()?
        };
        let fields = args.as_object().unwrap();
        let id = args["id"].as_str().unwrap_or_default();
        let read = |s: &Skill, path: &str| {
            crate::sync::read_document(self,&reg,s,path).ok_or_else(||"File or section unavailable. Check the path and heading fragment. The skill must be local or already published.".to_owned())
        };
        let result = match name {
            // Keep old calls working for clients with a cached tool list.
            "skills_read" | "skills_catalog" => match fields.len() {
                0 => crate::agents::summary(self, &reg),
                1 => {
                    let (s, path) = reg
                        .read_target(name, fields)
                        .ok_or("Unknown skill or invalid path")?;
                    read(s, &path)?
                }
                _ => return Err("Pass one path or no arguments.".into()),
            },
            "agent_install" | "agent_skills_install" if fields.len() == 1 => {
                let path = args["path"].as_str().ok_or("Missing path")?;
                let r = self.agents(Some(if name == "agent_install" {
                    crate::agents::Install::File(path)
                } else {
                    crate::agents::Install::Skills(path)
                }))?;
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
            "get_skill" => {
                let skill = raw["skills"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|s| s["id"] == id)
                    .ok_or("Unknown skill")?;
                return Ok(Reply::data(
                    format!("{id}: read response.structuredContent for the settings."),
                    skill.clone(),
                ));
            }
            "add_skill" | "edit_skill" | "delete_skill" | "add_category" | "edit_category"
            | "delete_category" => {
                let (action, _) = name.split_once('_').unwrap();
                let verb = match action {
                    "add" => "Added",
                    "edit" => "Updated",
                    _ => "Removed",
                };
                let uri = self.change(name, args)?;
                format!("{verb} {uri}")
            }
            _ if fields.is_empty() => {
                let key = name.strip_prefix("skills_for_").ok_or("Unknown tool")?;
                let views = reg.views();
                let view = views
                    .get(key)
                    .filter(|v| v.tool)
                    .ok_or("Unknown or disabled category")?;
                read(view.node, "SKILL.md")?
            }
            _ => return Err("Unknown tool or invalid arguments".into()),
        };
        Ok(Reply::Text(result))
    }
}
impl ServerHandler for Store {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().enable_tool_list_changed().build())
            .with_server_info(Implementation::new("skillhub",env!("CARGO_PKG_VERSION")))
            .with_instructions("Use the available summary first. Pass a short path or full skill://skillhub/ URI to skills_read as path. Call skills_read without arguments only if you need the summary. Use skills_for_<category> for category guidance.")
    }
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let store = self.clone();
        let list = tokio::task::spawn_blocking(move || {
            store.catalog().map(|(_, reg)| tools(&reg, &store))
        })
        .await
        .map_err(|e| ErrorData::internal_error(e.to_string(), None))?
        .map_err(|e| ErrorData::internal_error(e, None))?;
        Ok(ListToolsResult::with_all_items(list))
    }
    async fn call_tool(
        &self,
        p: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let modern = context
            .protocol_version()
            .is_some_and(|v| !v.has_initialize());
        let args = Value::Object(p.arguments.unwrap_or_default());
        let reply = if p.name == "logs" {
            let q = serde_json::from_value(args)
                .map_err(|e| ErrorData::invalid_params(e.to_string(), None))?;
            crate::diagnostics::read(q).await.map(Reply::Text)
        } else {
            let store = self.clone();
            tokio::task::spawn_blocking(move || store.dispatch(&p.name, args))
                .await
                .map_err(|e| ErrorData::internal_error(e.to_string(), None))?
        };
        Ok(render(reply, modern))
    }
}
