//! Local stdio MCP server binary (`protogen-mcp`) for Antigravity.
//!
//! Strictly read-only and sandboxed research tools only (zero open ports,
//! zero live order-execution tools, zero API keys).

use std::io::{self, BufRead, Write};

use pg_mcp::{dispatch_mcp_request, McpRequest, McpResponse};
use serde_json::{json, Value};

fn main() {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();

    for line in stdin.lock().lines() {
        let Ok(raw) = line else {
            break;
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }

        let response = match serde_json::from_str::<McpRequest>(trimmed) {
            Ok(req) => dispatch_mcp_request(&req),
            Err(err) => McpResponse {
                jsonrpc: "2.0".to_owned(),
                id: Value::Null,
                result: None,
                error: Some(json!({
                    "code": -32700,
                    "message": format!("parse error: {err}")
                })),
            },
        };

        if let Ok(encoded) = serde_json::to_string(&response) {
            let _ = writeln!(out, "{encoded}");
            let _ = out.flush();
        }
    }
}
