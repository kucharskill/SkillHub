use serde_json::{Value, json};
use std::collections::BTreeMap;

// Convert earlier category assignments once, before validating the entire graph.
pub fn normalize(raw: &mut Value) -> Result<bool, String> {
    let fields = raw.as_object_mut().ok_or("Expected a mapping")?;
    let categories = fields.remove("categories");
    let items = fields
        .get_mut("skills")
        .and_then(Value::as_array_mut)
        .ok_or("Expected a skills list")?;
    let mut groups = BTreeMap::<String, Value>::new();
    if let Some(meta) = categories.as_ref() {
        for (key, value) in meta.as_object().ok_or("Invalid categories")? {
            if !value.is_null() && !value.is_object() {
                return Err("Invalid category".into());
            }
            groups.insert(
                key.clone(),
                if value.is_null() {
                    json!({})
                } else {
                    value.clone()
                },
            );
        }
    }
    let mut changed = categories.is_some();
    for item in items.iter_mut() {
        let fields = item.as_object_mut().ok_or("Expected a skill object")?;
        if let Some(key) = fields.remove("category") {
            // Legacy category assignments used hidden to skip membership entirely.
            let hidden = fields
                .remove("hidden")
                .as_ref()
                .map_or(Ok(false), |v| v.as_bool().ok_or("Invalid hidden flag"))?;
            changed = true;
            let key = key.as_str().ok_or("Invalid category")?;
            let group = groups.entry(key.into()).or_insert_with(|| json!({}));
            if !hidden {
                if group.get("children").is_none() {
                    group["children"] = json!([])
                }
                group["children"]
                    .as_array_mut()
                    .ok_or("Invalid children")?
                    .push(fields.get("id").ok_or("Missing id")?.clone());
            }
        }
    }
    for (key, mut group) in groups {
        if let Some(current) = items
            .iter_mut()
            .find(|s| s["type"] == "category" && s.get("route").unwrap_or(&s["id"]) == &key)
        {
            for (k, v) in group.as_object_mut().unwrap().iter_mut() {
                if k == "children" {
                    if current.get(k).is_none() {
                        current[k] = json!([])
                    }
                    current[k]
                        .as_array_mut()
                        .ok_or("Invalid children")?
                        .append(v.as_array_mut().ok_or("Invalid children")?);
                } else {
                    current[k] = v.take()
                }
            }
        } else {
            let mut id = key.clone();
            while items.iter().any(|s| s["id"] == id) {
                id = format!("category-{id}");
                group["route"] = json!(key);
            }
            group["id"] = json!(id);
            group["type"] = json!("category");
            items.push(group);
        }
    }
    for item in items {
        let fields = item.as_object_mut().ok_or("Expected a skill object")?;
        if let Some(old) = fields.remove("category_description") {
            changed = true;
            // Preserve the effective description used by older releases.
            if !old.is_null()
                && !old
                    .as_str()
                    .ok_or("Invalid category_description")?
                    .trim()
                    .is_empty()
            {
                fields.insert("description".into(), old);
            }
        }
    }
    Ok(changed)
}
