use crate::registry::{Category, Registry, Skill};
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
            "agent_skills_install",
            "Register an existing agent skills folder by absolute path, for example C:/Users/me/.codex/skills, and copy every visible Skill Hub skill there as <skill>/SKILL.md. Skill Hub then keeps its copies current and removes copies of hidden or deleted skills. Other skills in the folder stay unchanged.",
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
            "skills_catalog",
            "List category links and short paths by priority. Pass category for guidance or skill for a short path (wordcraft.md#toc, wordcraft.md#overview, wordcraft.md or alias/references/guide.md).",
            json!({"type":"object","properties":{"skill":{"type":"string"},"category":{"type":"string"}},"maxProperties":1,"additionalProperties":false}),
        ),
        tool(
            "skills_read",
            "Read Markdown by full skill://skillhub/ URI. Use #toc for contents, #slug for a section, or no fragment for the full document. Physical documents include local root and file paths. Pass linked URIs verbatim, including any ../ segments.",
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
                    "Discover skills and user preferences for {}. {} Pass listed paths to skills_catalog or full links to skills_read.",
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
    fn dispatch(&self, name: &str, args: Value) -> Result<Reply, String> {
        let (raw, reg) = if matches!(name, "agent_install" | "agent_skills_install" | "update") {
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
                md.push_str("\n\n");
                md.push_str(&crate::sync::sections::suggest(self, &reg, guide))
            }
            if !v.skills.is_empty() {
                md.push_str("\n\n## Skills\n")
            }
            for s in &v.skills {
                s.append_listing(self, &mut md);
            }
            Ok(md)
        };
        let read = |alias: &str, path: &str| -> Result<String, String> {
            let s = reg
                .skills
                .iter()
                .find(|s| s.id == alias)
                .ok_or("Unknown skill")?;
            crate::sync::read_document(self,&reg, s, path).ok_or_else(|| {
                "File or section unavailable. Check the path and heading fragment. The skill must be local or already published.".into()
            })
        };
        let result = match name {
            "skills_catalog" => match fields.len() {
                0 => crate::agents::summary(self, &reg),
                1 if args["category"].is_string() => {
                    category(args["category"].as_str().unwrap(), false)?
                }
                1 if args["skill"].is_string() => {
                    let (id, path) =
                        crate::sync::sections::shortcut(args["skill"].as_str().unwrap());
                    read(id, &path)?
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
                self.change(name, args)?;
                if inferred {
                    format!("Removed settings for {uri}. Category still in use.")
                } else {
                    format!("{verb} {uri}")
                }
            }
            _ if fields.is_empty() => category(
                name.strip_prefix("skills_for_").ok_or("Unknown tool")?,
                true,
            )?,
            _ => return Err("Unknown tool or invalid arguments".into()),
        };
        Ok(Reply::Text(result))
    }
}
impl ServerHandler for Store {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().enable_tool_list_changed().build())
            .with_server_info(Implementation::new("skillhub",env!("CARGO_PKG_VERSION")))
            .with_instructions("Use the available summary first. Open skills_for_<category> or skills_catalog with category for guidance. Read a known skill via skills_catalog with a short path such as wordcraft.md#toc. Pass full skill://skillhub/ URIs to skills_read. Call skills_catalog without arguments only when you need the summary.")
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
