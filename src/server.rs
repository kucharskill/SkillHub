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
            "List categories and visible skill aliases by priority.",
            empty.clone(),
        ),
        tool(
            "skills_category",
            "Read category instructions and visible skills by category id.",
            id.clone(),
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
                &format!("skills_{key}"),
                &view.description,
                empty.clone(),
            ))
        }
    }
    list
}
impl Store {
    fn dispatch(&self, name: &str, args: Value) -> Result<(Value, bool), String> {
        let (raw, reg) = if matches!(name, "agent_install" | "update") {
            self.load()?
        } else {
            self.catalog()?
        };
        let views = reg.views();
        let id = args["id"].as_str().unwrap_or_default();
        let result = match name {
            "skills_catalog" => json!({"categories":views.iter().map(|(key,v)|json!({
                "id":key,"name":v.name,"description":v.description,"tool":v.tool,
                "skills":v.skills.iter().map(|s|json!({"id":s.id,"priority":s.priority})).collect::<Vec<_>>()
            })).collect::<Vec<_>>()}),
            "agent_install" if args.as_object().unwrap().len() == 1 => {
                self.agents(Some(args["path"].as_str().ok_or("Missing path")?))?
            }
            "update" => self.update(args, false)?,
            "get_skill" => raw["skills"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["id"] == id)
                .ok_or("Unknown skill")?
                .clone(),
            "skills_read" => {
                let uri = args["uri"].as_str().ok_or("Missing uri")?;
                let (alias, path) = uri
                    .strip_prefix("skill://skillhub/")
                    .and_then(|s| s.split_once('/'))
                    .ok_or("Invalid skill URI")?;
                let s = reg
                    .skills
                    .iter()
                    .find(|s| s.id == alias)
                    .ok_or("Unknown skill")?;
                if crate::registry::valid_path(path)
                    && let Some((md, refs)) = crate::sync::document(self, s, path)
                {
                    return Ok((json!({"uri":uri,"markdown":md,"references":refs}), false));
                }
                let md = s
                    .read(self, path)
                    .ok_or("File unavailable. The skill must be local or already published.")?;
                json!({"uri":uri,"markdown":md})
            }
            "add_skill" | "edit_skill" | "delete_skill" | "add_category" | "edit_category"
            | "delete_category" => return self.change(name, args).map(|result| (result, true)),
            _ => {
                let key = if name == "skills_category" {
                    id
                } else {
                    name.strip_prefix("skills_").ok_or("Unknown tool")?
                };
                let view = views
                    .get(key)
                    .filter(|v| v.tool || name == "skills_category")
                    .ok_or("Unknown or disabled category tool")?;
                json!({"id":key,"name":view.name,"description":view.description,"markdown":view.markdown,
                    "skills":view.skills.iter().map(|s|s.listing(self)).collect::<Vec<_>>()})
            }
        };
        Ok((result, false))
    }
}
impl ServerHandler for Store {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().enable_tool_list_changed().build())
            .with_server_info(Implementation::new("skillhub",env!("CARGO_PKG_VERSION")))
            .with_instructions("Use skills_catalog to discover categories. Read matching skills_<category> or skills_category, then pass the full skill://skillhub/ URI to skills_read.")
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
                CallToolResult::structured(value)
            }
            Err(message) => CallToolResult::error(vec![ContentBlock::text(message)]),
        };
        Ok(CallToolResponse::Complete(reply))
    }
}
