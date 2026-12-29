//! Strictly allowlisted local stdio MCP JSON-RPC dispatcher.
//!
//! Enforces the hard boundary: ZERO live order placement, modification, closing,
//! RiskGuard bypass, or prop-firm limit-editing tools may ever exist or run.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::brief::McpError;
use crate::handlers::{execute_allowed_tool, McpContext};

/// Metadata describing an allowed read-only or sandboxed research MCP tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolSpec {
    /// Exact MCP tool name.
    pub name: &'static str,
    /// Human-readable description.
    pub description: &'static str,
    /// Whether this tool is purely read-only (`true`) vs. sandboxed research (`false`).
    pub read_only: bool,
}

/// Complete allowlist of tools exposed by `pg-mcp`.
pub const ALLOWED_TOOLS: &[ToolSpec] = &[
    ToolSpec {
        name: "pg_system_health",
        description: "Bridge heartbeat, SQLite/DuckDB status, active accounts, news staleness.",
        read_only: true,
    },
    ToolSpec {
        name: "pg_list_accounts",
        description: "List all prop/personal accounts and rule profile summaries.",
        read_only: true,
    },
    ToolSpec {
        name: "pg_account_compliance",
        description: "SOD equity, HWM, trailing lock, DD room, consistency %, qualifying days.",
        read_only: true,
    },
    ToolSpec {
        name: "pg_currency_exposure",
        description: "Signed net risk % across USD/EUR/GBP/JPY/AUD/CAD/CHF/NZD/XAU/XAG.",
        read_only: true,
    },
    ToolSpec {
        name: "pg_trade_journal",
        description: "Fills, intended vs actual slippage, spread, commission, swap, R-multiple.",
        read_only: true,
    },
    ToolSpec {
        name: "pg_strategy_attribution",
        description: "PnL/PF/expectancy grouped by pair, currency, session, dow, or strategy.",
        read_only: true,
    },
    ToolSpec {
        name: "pg_news_calendar",
        description: "Upcoming high-impact events mapped to affected FX/Metals pairs.",
        read_only: true,
    },
    ToolSpec {
        name: "pg_run_backtest",
        description: "Sandboxed backtest run using shared strategy/risk/compliance crates.",
        read_only: false,
    },
    ToolSpec {
        name: "pg_run_walk_forward",
        description: "Sandboxed chronological walk-forward validation with purge/embargo.",
        read_only: false,
    },
    ToolSpec {
        name: "pg_simulate_prop_survival",
        description: "Sandboxed Instant-Funding survival simulation vs. trailing DD.",
        read_only: false,
    },
    ToolSpec {
        name: "pg_export_daily_brief",
        description: "Refresh read-only ops/snapshots/daily_brief.{json,md}.",
        read_only: false,
    },
];

const FORBIDDEN_VERBS: &[&str] = &[
    "order",
    "place",
    "modify",
    "close",
    "cancel",
    "flatten",
    "execute",
    "disable_guard",
    "edit_limit",
];

/// Incoming JSON-RPC 2.0 MCP request envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpRequest {
    /// JSON-RPC version (`"2.0"`).
    pub jsonrpc: String,
    /// Request correlation ID.
    pub id: Value,
    /// MCP method name (`"initialize"`, `"tools/list"`, `"tools/call"`).
    pub method: String,
    /// Optional parameters object.
    #[serde(default)]
    pub params: Value,
}

/// Outgoing JSON-RPC 2.0 MCP response envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpResponse {
    /// JSON-RPC version (`"2.0"`).
    pub jsonrpc: String,
    /// Matching request ID.
    pub id: Value,
    /// Successful result payload.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    /// Error payload.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Value>,
}

/// Verifies a requested tool belongs strictly to [`ALLOWED_TOOLS`] and contains
/// no forbidden order-execution or risk-mutation verbs.
pub fn validate_tool_allowed(tool_name: &str) -> Result<&'static ToolSpec, McpError> {
    let lower = tool_name.to_ascii_lowercase();
    for verb in FORBIDDEN_VERBS {
        if lower.contains(verb) {
            return Err(McpError::ForbiddenTool {
                tool: tool_name.to_owned(),
                reason: format!("live execution/mutation verb '{verb}' is strictly forbidden"),
            });
        }
    }
    ALLOWED_TOOLS
        .iter()
        .find(|spec| spec.name == tool_name)
        .ok_or_else(|| McpError::ForbiddenTool {
            tool: tool_name.to_owned(),
            reason: "tool is not in the read-only/research allowlist".to_owned(),
        })
}

/// Dispatches a single MCP JSON-RPC request using default repository paths.
#[must_use]
pub fn dispatch_mcp_request(req: &McpRequest) -> McpResponse {
    dispatch_mcp_request_with_ctx(req, &McpContext::default())
}

/// Dispatches a single MCP JSON-RPC request against an explicit read-only [`McpContext`],
/// enforcing the hard security boundary before invoking any handler.
#[must_use]
pub fn dispatch_mcp_request_with_ctx(req: &McpRequest, ctx: &McpContext) -> McpResponse {
    match req.method.as_str() {
        "initialize" => McpResponse {
            jsonrpc: "2.0".to_owned(),
            id: req.id.clone(),
            result: Some(json!({
                "serverInfo": {
                    "name": "protogen-mcp",
                    "version": env!("CARGO_PKG_VERSION"),
                    "exposesLiveOrderTools": false
                },
                "capabilities": { "tools": {} }
            })),
            error: None,
        },
        "tools/list" => {
            let tools: Vec<Value> = ALLOWED_TOOLS
                .iter()
                .map(|t| {
                    json!({
                        "name": t.name,
                        "description": t.description,
                        "annotations": { "readOnlyHint": t.read_only }
                    })
                })
                .collect();
            McpResponse {
                jsonrpc: "2.0".to_owned(),
                id: req.id.clone(),
                result: Some(json!({ "tools": tools })),
                error: None,
            }
        }
        "tools/call" => {
            let tool_name = req.params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            match validate_tool_allowed(tool_name) {
                Ok(spec) => match execute_allowed_tool(spec.name, &args, ctx) {
                    Ok(payload) => McpResponse {
                        jsonrpc: "2.0".to_owned(),
                        id: req.id.clone(),
                        result: Some(json!({
                            "content": [{
                                "type": "text",
                                "text": serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_owned())
                            }],
                            "structuredContent": payload
                        })),
                        error: None,
                    },
                    Err(err_msg) => McpResponse {
                        jsonrpc: "2.0".to_owned(),
                        id: req.id.clone(),
                        result: None,
                        error: Some(json!({
                            "code": -32000,
                            "message": err_msg
                        })),
                    },
                },
                Err(err) => McpResponse {
                    jsonrpc: "2.0".to_owned(),
                    id: req.id.clone(),
                    result: None,
                    error: Some(json!({
                        "code": -32601,
                        "message": err.to_string()
                    })),
                },
            }
        }
        _ => McpResponse {
            jsonrpc: "2.0".to_owned(),
            id: req.id.clone(),
            result: None,
            error: Some(json!({
                "code": -32601,
                "message": format!("unsupported method '{}'", req.method)
            })),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowlist_permits_read_only_and_rejects_live_order_tools() {
        assert!(validate_tool_allowed("pg_account_compliance").is_ok());
        assert!(validate_tool_allowed("pg_currency_exposure").is_ok());
        assert!(validate_tool_allowed("pg_place_order").is_err());
        assert!(validate_tool_allowed("pg_close_position").is_err());
        assert!(validate_tool_allowed("pg_disable_guard").is_err());
        assert!(validate_tool_allowed("pg_edit_limits").is_err());

        for spec in ALLOWED_TOOLS {
            assert!(validate_tool_allowed(spec.name).is_ok());
        }
    }

    #[test]
    fn dispatcher_blocks_forbidden_tools_over_json_rpc() {
        let req = McpRequest {
            jsonrpc: "2.0".to_owned(),
            id: json!(7),
            method: "tools/call".to_owned(),
            params: json!({ "name": "pg_place_order", "arguments": {} }),
        };
        let res = dispatch_mcp_request(&req);
        assert!(res.result.is_none());
        assert!(res.error.is_some());
    }
}
