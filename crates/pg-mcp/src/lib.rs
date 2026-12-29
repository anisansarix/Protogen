//! Local stdio MCP server and `ops/snapshots/` JSON/Markdown brief exporter for Antigravity.
//!
//! **Hard Security Boundary:** strictly read-only operator tools and sandboxed research
//! tools ONLY. MUST NEVER expose live order placement, modification, closing, or limit-editing
//! tools to AI clients.

pub mod brief;
pub mod handlers;
pub mod protocol;

pub use brief::{render_daily_brief_markdown, write_daily_brief_files, DailyBrief, McpError};
pub use handlers::{execute_allowed_tool, McpContext};
pub use protocol::{
    dispatch_mcp_request, dispatch_mcp_request_with_ctx, validate_tool_allowed, McpRequest,
    McpResponse, ToolSpec, ALLOWED_TOOLS,
};

/// Security invariant confirming zero live order-execution tools are exposed.
pub const EXPOSES_LIVE_ORDER_TOOLS: bool = false;
