//! The MCP executor under `RUSTSCRAPLING_PUBLIC_ONLY`
//! ([`rustscrapling_request::policy`], D-042).

use rustscrapling_request::policy::public_only;

/// The MCP executor's destination policy under the switch.
pub fn mcp_policy(
    mut policy: rustscrapling_mcp::NetworkPolicy,
) -> rustscrapling_mcp::NetworkPolicy {
    if public_only() {
        policy.block_private = true;
    }
    policy
}

/// An MCP backend with the switch applied, for callers that used the default.
pub fn mcp_backend() -> rustscrapling_mcp::RuntimeBackend {
    rustscrapling_mcp::RuntimeBackend::with_policy(mcp_policy(Default::default()))
}

/// The process's MCP server, for callers that used `RustScraplingMcp::default()`.
pub fn mcp_server() -> rustscrapling_mcp::RustScraplingMcp {
    mcp_server_with_limitbreak(None)
}

/// The process's MCP server with an optional opt-in LimitBreak runtime (D-060).
pub fn mcp_server_with_limitbreak(
    limitbreak: Option<std::sync::Arc<rustscrapling_fetch::LimitBreakRuntime>>,
) -> rustscrapling_mcp::RustScraplingMcp {
    rustscrapling_mcp::RustScraplingMcp::with_backend(std::sync::Arc::new(
        mcp_backend().with_limitbreak(limitbreak),
    ))
}
