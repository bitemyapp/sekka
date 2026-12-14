//! Sandboxed single-tool preparation and execution for remote callers.
//!
//! Enables a model running on another machine to run individual tools on this
//! machine's daemon without requiring a model configured here, while preserving
//! this machine's command policy, approval requirements, and `PR_SET_NO_NEW_PRIVS`.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use serde_json::Value;

use crate::desktop::Desktop;
use crate::event::{Approval, ToolCall, ToolOutput, ToolStatus};
use crate::options::Options;
use crate::tools;

/// Strict allowlist of tools that may be invoked remotely by a peer.
pub const REMOTE_TOOL_NAMES: &[&str] = &[
    "run_command",
    "read_file",
    "write_file",
    "edit_file",
    "system_usage",
];

/// A parsed, policy-checked remote tool call together with the hardened options
/// it should execute under once approved.
#[derive(Clone, Debug)]
pub struct PreparedTool {
    pub call: ToolCall,
    pub approval: Approval,
    pub options: Options,
}

fn harden_options(o: &mut Options) {
    o.tools.generic.run_as_root = false;
    o.tools.generic.desktop_control = false;
    o.tools.generic.screen_vision = false;
    o.tools.generic.clipboard = false;
    o.desktop_control = false;
    o.screen_vision = false;
    o.clipboard = false;
    o.tts_output = false;
    o.vision = false;
    o.vision_buffer = None;
    o.preflight_frame = None;
    o.fleet = None;
    if o.effective_permission_mode() == tasuke_models::PermissionMode::Bypass {
        o.set_permission_mode(tasuke_models::PermissionMode::Auto);
    }
    o.no_new_privs = true;
}

fn is_allowed_call(call: &ToolCall) -> bool {
    matches!(
        call,
        ToolCall::RunCommand { .. }
            | ToolCall::ReadFile { .. }
            | ToolCall::WriteFile { .. }
            | ToolCall::EditFile { .. }
            | ToolCall::SystemUsage
    )
}

/// Validate, parse, and evaluate approval policy for a remote single-tool request.
pub fn prepare(name: &str, arguments: &Value, options: &Options) -> Result<PreparedTool, String> {
    if !REMOTE_TOOL_NAMES.contains(&name) {
        return Err(format!("Tool {name:?} is not permitted for remote execution."));
    }

    let mut opts = options.clone();
    harden_options(&mut opts);

    let offered: Vec<String> = REMOTE_TOOL_NAMES.iter().map(|s| (*s).to_owned()).collect();
    let args_str = if arguments.is_null() {
        "{}".to_owned()
    } else {
        serde_json::to_string(arguments).map_err(|e| format!("invalid tool arguments: {e}"))?
    };

    let cancel = AtomicBool::new(false);
    let shots_dir = opts.data_dir.path().join("remote-tools");
    let desktop = Desktop::new(&opts, &cancel, shots_dir);
    let call = tools::parse(name, &args_str, &offered, &desktop);
    if let ToolCall::Invalid { error, .. } = &call {
        return Err(error.clone());
    }
    if !is_allowed_call(&call) {
        return Err(format!("Tool {name:?} is not permitted for remote execution."));
    }

    let approval = match tools::approval(&call, &opts, false) {
        Approval::AskRoot { .. } => Approval::Refused {
            reason: "Running as administrator isn't allowed remotely.".into(),
        },
        other => other,
    };

    Ok(PreparedTool { call, approval, options: opts })
}

/// Execute a previously prepared remote tool on a fresh OS thread with
/// `PR_SET_NO_NEW_PRIVS` set irreversibly on that thread.
pub fn execute_no_new_privs(call: ToolCall, mut options: Options, cancel: Arc<AtomicBool>) -> ToolOutput {
    if !is_allowed_call(&call) {
        return ToolOutput::with_status(ToolStatus::Refused, "Tool is not permitted for remote execution.");
    }
    harden_options(&mut options);

    let handle = std::thread::Builder::new()
        .name("tasuke-remote-tool".into())
        .spawn(move || {
            if !crate::agent::forbid_new_privileges() {
                return ToolOutput::with_status(
                    ToolStatus::Refused,
                    "Tasuke couldn't give up administrator rights for this tool call, so it didn't run.",
                );
            }
            let shots_dir = options.data_dir.path().join("remote-tools");
            let mut desktop = Desktop::new(&options, &cancel, shots_dir);
            tools::execute(&call, &options, &mut desktop, &cancel, false).output
        });

    match handle {
        Ok(join) => match join.join() {
            Ok(output) => output,
            Err(_) => ToolOutput::failed("remote tool worker stopped unexpectedly"),
        },
        Err(e) => ToolOutput::failed(format!("couldn't start remote tool thread: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use serde_json::json;
    use tasuke_models::PermissionMode;

    use crate::options::{DataDir, home_dir};

    fn base_options(root: &std::path::Path) -> Options {
        let mut o = Options::new("", "");
        o.data_dir = DataDir::new(root.join("data"));
        o.act = true;
        o.set_permission_mode(PermissionMode::Manual);
        o
    }

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "tasuke-remote-tool-{label}-{}-{}",
            std::process::id(),
            crate::ids::random_hex(4)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn rejects_disallowed_tools() {
        let root = temp_dir("reject");
        let opts = base_options(&root);
        for forbidden in ["run_as_root", "screenshot", "click", "read_clipboard", "memory_exec"] {
            let err = prepare(forbidden, &json!({}), &opts).unwrap_err();
            assert!(err.contains("not permitted"), "{forbidden}: {err}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn read_only_command_runs_with_no_new_privs() {
        let root = temp_dir("nonewprivs");
        let opts = base_options(&root);
        let prepared = prepare(
            "run_command",
            &json!({"command": "grep NoNewPrivs /proc/self/status", "purpose": "verify privilege drop"}),
            &opts,
        )
        .unwrap();
        assert_eq!(prepared.approval, Approval::None);
        assert!(prepared.options.no_new_privs);

        let out = execute_no_new_privs(prepared.call, prepared.options, Arc::new(AtomicBool::new(false)));
        assert_eq!(out.status, ToolStatus::Done, "{out:?}");
        assert!(out.text.contains("NoNewPrivs:\t1"), "unexpected output: {}", out.text);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn command_policy_respects_manual_act_off_auto_and_refused_under_bypass() {
        let root = temp_dir("policy");

        let manual = base_options(&root);
        let p = prepare(
            "run_command",
            &json!({"command": "touch /tmp/tasuke-should-not-run", "purpose": "test"}),
            &manual,
        )
        .unwrap();
        assert!(matches!(p.approval, Approval::Ask { .. }), "{:?}", p.approval);

        let mut act_off = base_options(&root);
        act_off.act = false;
        let p = prepare(
            "run_command",
            &json!({"command": "touch /tmp/tasuke-should-not-run", "purpose": "test"}),
            &act_off,
        )
        .unwrap();
        assert!(matches!(p.approval, Approval::Refused { .. }), "{:?}", p.approval);

        let mut auto = base_options(&root);
        auto.set_permission_mode(PermissionMode::Auto);
        let p = prepare(
            "run_command",
            &json!({"command": "touch /tmp/tasuke-should-not-run", "purpose": "test"}),
            &auto,
        )
        .unwrap();
        assert_eq!(p.approval, Approval::None);

        let mut bypass = base_options(&root);
        bypass.set_permission_mode(PermissionMode::Bypass);
        let p = prepare(
            "run_command",
            &json!({"command": "rm -rf ~", "purpose": "destructive test"}),
            &bypass,
        )
        .unwrap();
        assert_eq!(p.options.effective_permission_mode(), PermissionMode::Auto);
        assert!(matches!(p.approval, Approval::Refused { .. }), "{:?}", p.approval);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn write_and_edit_compute_diffs_and_apply_when_executed() {
        let root = temp_dir("files");
        let target = root.join("sample.txt");
        let opts = base_options(&root);

        let prepared = prepare(
            "write_file",
            &json!({"path": target.to_string_lossy(), "content": "hello\nworld\n"}),
            &opts,
        )
        .unwrap();
        assert!(matches!(prepared.approval, Approval::Ask { .. }), "{:?}", prepared.approval);
        match &prepared.call {
            ToolCall::WriteFile { diff, .. } => assert!(diff.contains("+hello"), "{diff}"),
            other => panic!("expected WriteFile, got {other:?}"),
        }
        assert!(!target.exists(), "prepare must not mutate disk");

        let out = execute_no_new_privs(prepared.call, prepared.options, Arc::new(AtomicBool::new(false)));
        assert_eq!(out.status, ToolStatus::Done, "{out:?}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "hello\nworld\n");

        let edited = prepare(
            "edit_file",
            &json!({"path": target.to_string_lossy(), "old": "world", "new": "sekka"}),
            &opts,
        )
        .unwrap();
        assert!(matches!(edited.approval, Approval::Ask { .. }), "{:?}", edited.approval);
        match &edited.call {
            ToolCall::EditFile { diff, .. } => {
                assert!(diff.contains("-world"), "{diff}");
                assert!(diff.contains("+sekka"), "{diff}");
            }
            other => panic!("expected EditFile, got {other:?}"),
        }
        let out = execute_no_new_privs(edited.call, edited.options, Arc::new(AtomicBool::new(false)));
        assert_eq!(out.status, ToolStatus::Done, "{out:?}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "hello\nsekka\n");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sensitive_read_still_asks_even_if_caller_requests_bypass() {
        let root = temp_dir("sensitive-read");
        let mut opts = base_options(&root);
        opts.set_permission_mode(PermissionMode::Bypass);

        let key_path = home_dir().join(".ssh/id_ed25519");
        let prepared = prepare("read_file", &json!({"path": key_path.to_string_lossy()}), &opts).unwrap();
        assert_eq!(prepared.options.effective_permission_mode(), PermissionMode::Auto);
        assert!(matches!(prepared.approval, Approval::Ask { .. }), "{:?}", prepared.approval);

        let _ = std::fs::remove_dir_all(&root);
    }
}
