//! The only place that builds MCP tool results.
use rmcp::model::{CallToolResponse, CallToolResult, ContentBlock};
use serde_json::Value;

pub enum Reply {
    Text(String),
    /// Clients may show only `value` or only the text. Anything the agent must know
    /// belongs in `value`. The summary must not be its only source.
    Data {
        summary: String,
        value: Value,
    },
}

impl Reply {
    pub fn data(summary: impl Into<String>, value: Value) -> Self {
        Self::Data {
            summary: summary.into(),
            value,
        }
    }
}

/// `modern` clients get the data once, with a pointer to it in the text.
/// Earlier protocol revisions get the full data in both fields.
pub fn render(reply: Result<Reply, String>, modern: bool) -> CallToolResponse {
    CallToolResponse::Complete(match reply {
        Err(error) => CallToolResult::error(vec![ContentBlock::text(error)]),
        Ok(Reply::Text(text)) => CallToolResult::success(vec![ContentBlock::text(text)]),
        Ok(Reply::Data { summary, value }) if modern => {
            let mut result = CallToolResult::success(vec![ContentBlock::text(summary)]);
            result.structured_content = Some(value);
            result
        }
        Ok(Reply::Data { value, .. }) => CallToolResult::structured(value),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn result(reply: Result<Reply, String>, modern: bool) -> Value {
        let CallToolResponse::Complete(result) = render(reply, modern) else {
            panic!("incomplete result");
        };
        json!(result)
    }

    #[test]
    fn data_is_complete_for_every_client() {
        let value = json!({"id":"demo","hidden":true});
        for modern in [true, false] {
            let r = result(Ok(Reply::data("Read it.", value.clone())), modern);
            assert_eq!(r["structuredContent"], value);
            assert_eq!(r["content"].as_array().unwrap().len(), 1);
            let text = r["content"][0]["text"].as_str().unwrap();
            if modern {
                assert_eq!(text, "Read it.");
            } else {
                assert_eq!(serde_json::from_str::<Value>(text).unwrap(), value);
            }
        }
    }

    #[test]
    fn text_and_errors_use_one_block() {
        for modern in [true, false] {
            for (reply, failed) in [
                (Ok(Reply::Text("a".into())), false),
                (Err("a".into()), true),
            ] {
                let r = result(reply, modern);
                assert_eq!(r["content"], json!([{"type":"text","text":"a"}]));
                assert_eq!(r["isError"], json!(failed));
                assert!(r.get("structuredContent").is_none());
            }
        }
    }
}
