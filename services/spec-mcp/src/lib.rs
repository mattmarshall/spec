//! spec-mcp — a minimal MCP (Model Context Protocol) server surface for spec.
//!
//! Copied from fastverk's `fastverk-mcp` crate (rev a64751c0cc85) on 2026-12-26 so
//! that spec builds without access to a private repository. The two copies are
//! independent from here on.
//!
//! Transport: **Streamable HTTP** — a single `POST /mcp` endpoint speaking
//! JSON-RPC 2.0, answering with `application/json` (no SSE streaming yet). A
//! plugin registers its ops as *tools* — name, description, JSON-schema inputs,
//! and an async handler — and gets an axum [`Router`] it merges into its facade.
//!
//! The per-request context `C` (e.g. the plugin's backend plus the caller's
//! resolved token) is built from the request headers by a factory the plugin
//! supplies, so every tool runs **as the signed-in user**: the chat host forwards
//! the user's identity, the gateway injects `X-Fastverk-Github-Token`, and the
//! context factory turns that into a per-request client. The server never holds a
//! broad service credential of its own.
//!
//! ```ignore
//! let router = McpServer::new("forge", "0.1.0", move |headers| {
//!         Arc::new(Ctx { backend: backend.clone(), gh: octocrab_from(headers) })
//!     })
//!     .tool("list_repos", "List repositories.", schema, |args, ctx| {
//!         Box::pin(async move { ctx.backend.list_repos(&args).await })
//!     })
//!     .router();
//! ```

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};

/// The MCP protocol version this server advertises.
const PROTOCOL_VERSION: &str = "2025-03-26";

/// A boxed async tool result — the tool's output as JSON.
pub type ToolFuture = Pin<Box<dyn Future<Output = anyhow::Result<Value>> + Send>>;

/// A tool handler: `(arguments, context) -> future<json result>`.
pub type ToolFn<C> = Arc<dyn Fn(Value, Arc<C>) -> ToolFuture + Send + Sync>;

/// Builds the per-request context from the inbound headers (e.g. resolve the
/// caller's token into a backend client). Runs on every `tools/call`.
pub type ContextFactory<C> = Arc<dyn Fn(&HeaderMap) -> Arc<C> + Send + Sync>;

struct Tool<C> {
    name: String,
    description: String,
    input_schema: Value,
    handler: ToolFn<C>,
}

/// An MCP server: a named tool registry plus a context factory.
pub struct McpServer<C> {
    name: String,
    version: String,
    tools: Vec<Tool<C>>,
    make_ctx: ContextFactory<C>,
}

impl<C: Send + Sync + 'static> McpServer<C> {
    /// Start a server. `make_ctx` builds the per-request context from headers.
    pub fn new(
        name: impl Into<String>,
        version: impl Into<String>,
        make_ctx: impl Fn(&HeaderMap) -> Arc<C> + Send + Sync + 'static,
    ) -> Self {
        Self {
            name: name.into(),
            version: version.into(),
            tools: Vec::new(),
            make_ctx: Arc::new(make_ctx),
        }
    }

    /// Register a tool. `input_schema` is a JSON Schema object for the arguments.
    pub fn tool<F>(
        mut self,
        name: impl Into<String>,
        description: impl Into<String>,
        input_schema: Value,
        handler: F,
    ) -> Self
    where
        F: Fn(Value, Arc<C>) -> ToolFuture + Send + Sync + 'static,
    {
        self.tools.push(Tool {
            name: name.into(),
            description: description.into(),
            input_schema,
            handler: Arc::new(handler),
        });
        self
    }

    /// The axum router mounting `POST /mcp`. Merge it into the plugin's facade.
    pub fn router(self) -> Router {
        Router::new()
            .route("/mcp", post(handle_post::<C>))
            .with_state(Arc::new(self))
    }

    fn tools_list(&self) -> Value {
        let tools: Vec<Value> = self
            .tools
            .iter()
            .map(|t| {
                json!({
                    "name": t.name,
                    "description": t.description,
                    "inputSchema": t.input_schema,
                })
            })
            .collect();
        json!({ "tools": tools })
    }

    fn find(&self, name: &str) -> Option<&Tool<C>> {
        self.tools.iter().find(|t| t.name == name)
    }

    /// Handle one JSON-RPC message. Returns `None` for notifications (no `id`),
    /// which get no response body.
    async fn handle(&self, headers: &HeaderMap, msg: Value) -> Option<Value> {
        let id = msg.get("id").cloned();
        let is_notification = id.is_none();
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");

        let result: Result<Value, (i64, String)> = match method {
            "initialize" => Ok(json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": self.name, "version": self.version },
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(self.tools_list()),
            "tools/call" => self.call_tool(headers, msg.get("params")).await,
            // initialized + other client notifications: accept, no result.
            _ if method.starts_with("notifications/") => Ok(json!({})),
            _ => Err((-32601, format!("method not found: {method}"))),
        };

        if is_notification {
            return None;
        }
        Some(match result {
            Ok(v) => json!({ "jsonrpc": "2.0", "id": id, "result": v }),
            Err((code, message)) => {
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
            }
        })
    }

    async fn call_tool(&self, headers: &HeaderMap, params: Option<&Value>) -> Result<Value, (i64, String)> {
        let name = params
            .and_then(|p| p.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let args = params
            .and_then(|p| p.get("arguments"))
            .cloned()
            .unwrap_or_else(|| json!({}));
        let Some(tool) = self.find(name) else {
            return Err((-32602, format!("unknown tool '{name}'")));
        };
        let ctx = (self.make_ctx)(headers);
        // Per MCP, a tool that fails returns a *result* with isError=true (so the
        // model can see + recover from it), not a JSON-RPC protocol error.
        match (tool.handler)(args, ctx).await {
            Ok(v) => Ok(json!({
                "content": [{ "type": "text", "text": to_text(&v) }],
                "structuredContent": v,
                "isError": false,
            })),
            Err(e) => {
                tracing::warn!(tool = name, error = %format!("{e:#}"), "mcp tool error");
                Ok(json!({
                    "content": [{ "type": "text", "text": format!("{e:#}") }],
                    "isError": true,
                }))
            }
        }
    }
}

fn to_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        _ => serde_json::to_string(v).unwrap_or_else(|_| v.to_string()),
    }
}

/// `POST /mcp` — a single JSON-RPC message or a batch array.
async fn handle_post<C: Send + Sync + 'static>(
    State(server): State<Arc<McpServer<C>>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Some(arr) = body.as_array() {
        let mut out = Vec::new();
        for msg in arr {
            if let Some(resp) = server.handle(&headers, msg.clone()).await {
                out.push(resp);
            }
        }
        return if out.is_empty() {
            StatusCode::ACCEPTED.into_response()
        } else {
            Json(Value::Array(out)).into_response()
        };
    }
    match server.handle(&headers, body).await {
        Some(resp) => Json(resp).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}
