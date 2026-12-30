//! Local stdio MCP server binary (`protogen-mcp`) for Antigravity.
//!
//! Strictly read-only and sandboxed research tools only (zero open ports,
//! zero live order-execution tools, zero API keys).
//!
//! Usage:
//!   pg-mcp [--db data/protogen.db] [--config config] [--data-raw data/raw] [--snapshots ops/snapshots]

use std::env;
use std::io::{self, BufRead, Read, Write};
use std::path::PathBuf;

use pg_mcp::{dispatch_mcp_request_with_ctx, McpContext, McpRequest, McpResponse};
use serde_json::{json, Value};

fn main() {
    let args: Vec<String> = env::args().collect();
    let mut ctx = McpContext::default();
    let mut i = 1usize;
    while i < args.len() {
        match args[i].as_str() {
            "--db" if i + 1 < args.len() => {
                ctx.db_path = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--config" if i + 1 < args.len() => {
                ctx.config_dir = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--data-raw" if i + 1 < args.len() => {
                ctx.raw_data_dir = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--snapshots" if i + 1 < args.len() => {
                ctx.snapshots_dir = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            _ => {
                i += 1;
            }
        }
    }

    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let stdout = io::stdout();
    let mut out = stdout.lock();
    const MAX_MCP_LINE_BYTES: usize = 1_048_576;

    loop {
        let mut buf = Vec::new();
        let read_res = reader
            .by_ref()
            .take((MAX_MCP_LINE_BYTES + 1) as u64)
            .read_until(b'\n', &mut buf);
        let Ok(n) = read_res else {
            break;
        };
        if n == 0 {
            break;
        }
        if buf.len() > MAX_MCP_LINE_BYTES {
            let response = McpResponse {
                jsonrpc: "2.0".to_owned(),
                id: Value::Null,
                result: None,
                error: Some(json!({
                    "code": -32600,
                    "message": "request exceeded maximum allowed line size"
                })),
            };
            if let Ok(encoded) = serde_json::to_string(&response) {
                let _ = writeln!(out, "{encoded}");
                let _ = out.flush();
            }
            // Discard remainder of oversized line so framing recovers cleanly.
            if !buf.ends_with(b"\n") {
                let mut discard = Vec::new();
                loop {
                    discard.clear();
                    match reader.read_until(b'\n', &mut discard) {
                        Ok(0) | Err(_) => return,
                        Ok(_) if discard.ends_with(b"\n") => break,
                        Ok(_) => continue,
                    }
                }
            }
            continue;
        }
        let Ok(raw) = String::from_utf8(buf) else {
            let response = McpResponse {
                jsonrpc: "2.0".to_owned(),
                id: Value::Null,
                result: None,
                error: Some(json!({
                    "code": -32700,
                    "message": "parse error: invalid UTF-8"
                })),
            };
            if let Ok(encoded) = serde_json::to_string(&response) {
                let _ = writeln!(out, "{encoded}");
                let _ = out.flush();
            }
            continue;
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }

        let response = match serde_json::from_str::<McpRequest>(trimmed) {
            Ok(req) => dispatch_mcp_request_with_ctx(&req, &ctx),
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
