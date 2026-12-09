//! 只读外部查询：运维登记来源，页面只能引用。
//!
//! 来源走 MCP 的 streamable HTTP：initialize → notifications/initialized → tools/call。
//! 地址、工具名、页面白名单和展示分区都在 `OAMS_EXTERNAL_SOURCES` 里，页面自己改不了。

use serde_json::{Map, Value, json};
use sqlx::PgPool;
use std::collections::HashMap;
use std::time::Duration;

#[derive(Clone)]
pub struct Source {
    pub endpoint: String,
    pub tool: String,
    pub pages: Vec<String>,
    pub query_arg: String,
    pub arguments: Map<String, Value>,
    pub items_key: String,
    pub title_key: String,
    pub identifier_key: String,
    pub sections: Map<String, Value>,
}

pub fn load_env() -> HashMap<String, Source> {
    let Ok(raw) = std::env::var("OAMS_EXTERNAL_SOURCES") else {
        return HashMap::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(&raw) else {
        return HashMap::new();
    };
    let Some(entries) = value.as_object() else {
        return HashMap::new();
    };
    let mut sources = HashMap::new();
    for (name, entry) in entries {
        let Some(endpoint) = entry["endpoint"].as_str().filter(|url| valid_endpoint(url)) else {
            continue;
        };
        let Some(tool) = entry["tool"].as_str().filter(|tool| !tool.is_empty()) else {
            continue;
        };
        let pages: Vec<String> = entry["pages"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        let Some(sections) = entry["sections"].as_object().filter(|map| !map.is_empty()) else {
            continue;
        };
        let Some(title_key) = entry["title_key"].as_str() else {
            continue;
        };
        let Some(identifier_key) = entry["identifier_key"].as_str() else {
            continue;
        };
        if pages.is_empty() {
            continue;
        }
        sources.insert(
            name.clone(),
            Source {
                endpoint: endpoint.to_owned(),
                tool: tool.to_owned(),
                pages,
                query_arg: entry["query_arg"].as_str().unwrap_or("q").to_owned(),
                arguments: entry["arguments"].as_object().cloned().unwrap_or_default(),
                items_key: entry["items_key"].as_str().unwrap_or("items").to_owned(),
                title_key: title_key.to_owned(),
                identifier_key: identifier_key.to_owned(),
                sections: sections.clone(),
            },
        );
    }
    sources
}

/// 环境变量登记 + 工作台登记，同名时以环境变量为准（运维兜底优先）。
pub async fn load(pool: &PgPool) -> HashMap<String, Source> {
    let mut sources = load_env();
    let rows: Vec<(
        String,
        String,
        String,
        Vec<String>,
        String,
        String,
        String,
        String,
        String,
        String,
    )> = sqlx::query_as(
        "SELECT name, endpoint, tool, pages, query_arg, arguments::text, items_key,
                title_key, identifier_key, sections::text
           FROM oams.external_sources WHERE status = 'active' ORDER BY name",
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    for (
        name,
        endpoint,
        tool,
        pages,
        query_arg,
        arguments,
        items_key,
        title_key,
        identifier_key,
        sections,
    ) in rows
    {
        if sources.contains_key(&name) || !valid_endpoint(&endpoint) || pages.is_empty() {
            continue;
        }
        let sections = serde_json::from_str::<Value>(&sections)
            .ok()
            .and_then(|value| value.as_object().cloned())
            .filter(|map| !map.is_empty());
        let Some(sections) = sections else {
            continue;
        };
        sources.insert(
            name,
            Source {
                endpoint,
                tool,
                pages,
                query_arg,
                arguments: serde_json::from_str::<Value>(&arguments)
                    .ok()
                    .and_then(|value| value.as_object().cloned())
                    .unwrap_or_default(),
                items_key,
                title_key,
                identifier_key,
                sections,
            },
        );
    }
    sources
}

/// 只收 http(s) 完整地址，不带账号、片段与查询串（与 Python 的登记校验同一判据）。
fn valid_endpoint(raw: &str) -> bool {
    let Ok(url) = url::Url::parse(raw) else {
        return false;
    };
    matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some_and(|host| !host.is_empty())
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && url.query().is_none()
}

/// 一个来源能查成什么样：`disabled` / `idle` / `ready` / `empty` / `invalid` / `unavailable`。
pub async fn search(source: &Source, query: &str, section_keys: &[String]) -> Value {
    let query = query.trim();
    if query.is_empty() {
        return json!({"state": "idle", "query": ""});
    }
    if query.chars().count() > 100 {
        return json!({"state": "invalid", "query": ""});
    }
    match call(source, query).await {
        Ok(payload) => match rows(source, &payload, section_keys) {
            Ok(rows) => json!({
                "state": if rows.is_empty() { "empty" } else { "ready" },
                "rows": rows,
                "query": query,
            }),
            Err(_) => json!({"state": "unavailable", "query": query}),
        },
        Err(_) => json!({"state": "unavailable", "query": query}),
    }
}

fn rows(source: &Source, payload: &Value, section_keys: &[String]) -> Result<Vec<Value>, ()> {
    let items = payload[&source.items_key].as_array().ok_or(())?;
    if items.iter().take(12).any(|row| !row.is_object()) {
        return Err(());
    }
    let mut out = Vec::new();
    for row in items.iter().take(12) {
        let title = value_text(row.get(&source.title_key), "text");
        let code = value_text(row.get(&source.identifier_key), "text");
        if title.is_none() && code.is_none() {
            return Err(());
        }
        let mut sections = Vec::new();
        for key in section_keys {
            let Some(section) = source.sections.get(key) else {
                continue;
            };
            let columns = section["columns"].as_array().cloned().unwrap_or_default();
            let mut fields = Vec::new();
            for column in columns {
                let Some(column_key) = column["key"].as_str() else {
                    continue;
                };
                let kind = column["kind"].as_str().unwrap_or("text");
                fields.push(json!({
                    "label": column["label"].as_str().unwrap_or(column_key),
                    "value": value_text(row.get(column_key), kind),
                    "kind": kind,
                }));
            }
            sections.push(json!({
                "label": section["label"].as_str().unwrap_or(key),
                "fields": fields,
            }));
        }
        out.push(json!({
            "title": title.clone().or_else(|| code.clone()).unwrap_or_default(),
            "code": code,
            "sections": sections,
        }));
    }
    Ok(out)
}

/// 一个值按列的类型念出来：数字读不出来的当没值，文本最长 240 字。
fn value_text(value: Option<&Value>, kind: &str) -> Option<String> {
    let value = value?;
    let text = match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        _ => return None,
    };
    let text = text.trim().to_owned();
    if text.is_empty() {
        return None;
    }
    if kind == "number" && text.parse::<f64>().is_err() {
        return None;
    }
    Some(text.chars().take(240).collect())
}

async fn call(source: &Source, query: &str) -> Result<Value, ()> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|_| ())?;
    let session = rpc(
        &client,
        &source.endpoint,
        None,
        json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "oams", "version": "0.2"},
            }
        }),
    )
    .await?;
    // 初始化通知没有响应体，发出去就行。
    let _ = client
        .post(&source.endpoint)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream")
        .header("MCP-Protocol-Version", "2025-06-18")
        .headers(session_headers(session.0.as_deref()))
        .body(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}).to_string())
        .send()
        .await;
    let mut arguments = source.arguments.clone();
    arguments.insert(source.query_arg.clone(), Value::String(query.to_owned()));
    let result = rpc(
        &client,
        &source.endpoint,
        session.0.as_deref(),
        json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {"name": source.tool, "arguments": arguments},
        }),
    )
    .await?;
    let result = &result.1;
    if result["result"]["isError"].as_bool() == Some(true) {
        return Err(());
    }
    if let Some(structured) = result["result"].get("structuredContent")
        && !structured.is_null()
    {
        return Ok(unwrap_payload(structured.clone()));
    }
    if let Some(text) = result["result"]["content"]
        .as_array()
        .and_then(|content| content.first())
        .and_then(|item| item["text"].as_str())
    {
        return serde_json::from_str::<Value>(text)
            .map(unwrap_payload)
            .map_err(|_| ());
    }
    Err(())
}

/// 有的服务把载荷包在 `{"result": ...}` 里，与 Python 一样拆一层。
fn unwrap_payload(value: Value) -> Value {
    if let Some(object) = value.as_object()
        && object.len() == 1
        && let Some(inner) = object.get("result")
    {
        return inner.clone();
    }
    value
}

fn session_headers(session: Option<&str>) -> reqwest::header::HeaderMap {
    let mut headers = reqwest::header::HeaderMap::new();
    if let Some(session) = session
        && let Ok(value) = reqwest::header::HeaderValue::from_str(session)
    {
        headers.insert("mcp-session-id", value);
    }
    headers
}

async fn rpc(
    client: &reqwest::Client,
    endpoint: &str,
    session: Option<&str>,
    body: Value,
) -> Result<(Option<String>, Value), ()> {
    let response = client
        .post(endpoint)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream")
        .header("MCP-Protocol-Version", "2025-06-18")
        .headers(session_headers(session))
        .body(body.to_string())
        .send()
        .await
        .map_err(|_| ())?;
    let session = response
        .headers()
        .get("mcp-session-id")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let text = response.text().await.map_err(|_| ())?;
    let payload = if content_type.contains("text/event-stream") {
        let mut found = None;
        for line in text.lines() {
            let Some(data) = line.strip_prefix("data:") else {
                continue;
            };
            let Ok(value) = serde_json::from_str::<Value>(data.trim()) else {
                continue;
            };
            if value.get("result").is_some() || value.get("error").is_some() {
                found = Some(value);
            }
        }
        found.ok_or(())?
    } else {
        serde_json::from_str::<Value>(&text).map_err(|_| ())?
    };
    Ok((session, payload))
}
