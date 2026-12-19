//! Dependency-inverted bridge from `tasuke-agent` to `tasuke-daemon`'s fleet
//! discovery, sandboxed single-tool execution, and autonomous turn dispatch.
//!
//! `tasuke-daemon` depends on `tasuke-agent`, so `tasuke-agent` defines this
//! trait and `tasuke-daemon` supplies `DaemonFleetBridge` for local turns.
//! Remote turns and remote single-tool execution always clear `Options.fleet`
//! to prevent transitive machine-to-machine hopping.

use std::sync::atomic::AtomicBool;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::event::{Decision, ToolCall, ToolOutput};
use crate::ids::SessionId;

/// Summary of a peer machine discovered on the fleet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FleetMachineSummary {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dns_name: Option<String>,
    pub address: String,
    pub online: bool,
    pub reachable: bool,
    pub has_model: bool,
    pub remote_tools: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hardware: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_models_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_models: Vec<tasuke_models::SharedModelInfo>,
    pub active_turns: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Result of calling a sandboxed remote single tool on a peer daemon.
#[derive(Clone, Debug, PartialEq)]
pub enum FleetToolOutcome {
    Completed {
        call: ToolCall,
        output: ToolOutput,
    },
    NeedsApproval {
        approval_id: String,
        call: ToolCall,
        reason: String,
    },
}

/// Options when dispatching an autonomous turn on a peer machine that has a model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FleetDispatchOptions {
    pub session_id: Option<SessionId>,
    pub project: Option<String>,
    pub act: bool,
    pub permission_mode: tasuke_models::PermissionMode,
    pub wait: bool,
    pub wait_timeout_seconds: u32,
}

/// Result of dispatching a turn onto a peer daemon.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FleetDispatchResult {
    pub machine: String,
    pub session_id: SessionId,
    pub turn_id: u64,
    pub status: String,
    pub summary: String,
}

/// Summary of one session on a peer machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FleetSessionSummary {
    pub id: SessionId,
    pub title: String,
    pub project: Option<String>,
    pub running: bool,
}

/// Transcript summary for one session on a peer machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FleetSessionDetail {
    pub machine: String,
    pub session_id: SessionId,
    pub running: bool,
    pub transcript_summary: String,
}

/// Live performance and hardware-life telemetry reading for one machine (local or peer).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FleetTelemetryEntry {
    pub name: String,
    pub is_local: bool,
    pub reachable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telemetry: Option<tasuke_models::MachineTelemetry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Bridge allowing a local turn to discover peers, run sandboxed single tools,
/// and dispatch autonomous turns onto peer daemons.
pub trait FleetBridge: Send + Sync + std::fmt::Debug {
    fn list_machines(&self) -> Result<Vec<FleetMachineSummary>, String>;

    fn machine_telemetry(
        &self,
        machine: Option<&str>,
        refresh: bool,
    ) -> Result<Vec<FleetTelemetryEntry>, String> {
        let _ = (machine, refresh);
        Err("Machine telemetry is not available in this bridge.".into())
    }

    fn resolve_shared_model_base_url(&self, machine: &str) -> Result<String, String> {
        Err(format!("Peer model routing is not available for {machine:?}."))
    }

    fn run_tool(
        &self,
        machine: &str,
        tool: &str,
        arguments: Value,
        act: bool,
        permission_mode: tasuke_models::PermissionMode,
        project: Option<&str>,
    ) -> Result<FleetToolOutcome, String>;

    fn approve_tool(&self, machine: &str, approval_id: &str, decision: Decision) -> Result<ToolOutput, String>;

    fn dispatch_turn(
        &self,
        machine: &str,
        request: &str,
        opts: &FleetDispatchOptions,
        cancel: &AtomicBool,
    ) -> Result<FleetDispatchResult, String>;

    fn list_sessions(&self, machine: &str) -> Result<Vec<FleetSessionSummary>, String>;

    fn read_session(&self, machine: &str, session_id: &SessionId) -> Result<FleetSessionDetail, String>;
}
