//! Headless UI interaction tests for `aizome-askpass` using `aizome-kit`'s
//! test harness (clipboard paste, secret protection, keyboard shortcuts, and
//! `SSH_ASKPASS_PROMPT` modes).

use aizome_askpass::{APP_ID, Askpass, Outcome, Request, write_outcome};
use aizome_kit::sidestep_ui::{Key, Modifiers, NamedKey};
use aizome_kit::testing::Harness;
use std::process::ExitCode;

fn launch(args: &[&str], env_prompt: Option<&str>) -> (Harness<Askpass>, aizome_kit::WindowKey) {
    let req = Request::parse(args, env_prompt);
    let mut h = Harness::new(Askpass::new(req));
    let w = h.window();
    h.focus_window(w, true);
    (h, w)
}

#[test]
fn password_mode_typing_and_enter_submits_secret_and_exits_zero() {
    let (mut h, w) = launch(&["Enter passphrase for /home/user/.ssh/id_ed25519:"], None);
    assert_eq!(h.focused_name(w).as_deref(), Some("askpass-secret"));
    h.type_text(w, "correct-horse-battery-staple");
    h.named(w, NamedKey::Enter, Modifiers::NONE);
    assert!(h.platform.quit, "Enter submits and quits the dialog");

    let mut out = Vec::new();
    let code = write_outcome(h.program_mut().take_outcome(), &mut out);
    assert_eq!(code, ExitCode::SUCCESS);
    assert_eq!(out, b"correct-horse-battery-staple\n");
    assert_eq!(h.platform.clipboard, None);
    assert_eq!(h.platform.primary, None);
}

#[test]
fn password_mode_ctrl_v_and_super_v_paste_without_leaking_secret() {
    let (mut h, w) = launch(&["Password for 'https://github.com':"], None);
    assert_eq!(h.focused_name(w).as_deref(), Some("askpass-secret"));

    // Ctrl+V pastes clipboard text and strips trailing CRLF instead of appending a space.
    h.platform.clipboard = Some("ghp_exampleToken123\r\n".into());
    h.key(w, Key::Character("v".into()), Modifiers::CONTROL);

    // Ctrl+A selects all, Ctrl+Shift+V replaces cleanly.
    h.key(w, Key::Character("a".into()), Modifiers::CONTROL);
    h.platform.clipboard = Some("pasted-secret\n".into());
    h.key(w, Key::Character("V".into()), Modifiers::CONTROL | Modifiers::SHIFT);

    // Super+V (Aizome native command key) also pastes at the caret.
    h.platform.clipboard = Some("-tail".into());
    h.command(w, 'v');

    // Attempt to copy/cut back out of the password field: must never modify clipboard or primary.
    h.platform.clipboard = None;
    h.platform.primary = None;
    h.key(w, Key::Character("a".into()), Modifiers::CONTROL);
    h.command(w, 'c');
    h.command(w, 'x');
    h.key(w, Key::Character("c".into()), Modifiers::CONTROL);
    h.key(w, Key::Character("x".into()), Modifiers::CONTROL);
    assert_eq!(h.platform.clipboard, None, "password must never be copied to clipboard");
    assert_eq!(h.platform.primary, None, "password must never be published to primary selection");
    assert_eq!(h.selection(w), None, "password selection must not be exported");

    // Inspection/a11y tree must not expose the password value.
    let inspected = h.inspected(w);
    let field = inspected.iter().find(|e| e["name"] == "askpass-secret").expect("password field");
    assert_eq!(field["role"], "passwordinput");
    assert!(field.get("text").is_none() && field.get("value").is_none());

    // Submit via OK button.
    let ok = h.find_id(w, "askpass-ok").expect("OK button");
    h.click(w, ok.center());
    assert!(h.platform.quit);

    let mut out = Vec::new();
    let code = write_outcome(h.program_mut().take_outcome(), &mut out);
    assert_eq!(code, ExitCode::SUCCESS);
    assert_eq!(out, b"pasted-secret-tail\n");
}

#[test]
fn password_mode_show_hide_toggle_preserves_secret_protections() {
    let (mut h, w) = launch(&["[sudo] password for alice:"], None);
    h.platform.clipboard = Some("top-secret-42".into());
    h.key(w, Key::Character("v".into()), Modifiers::CONTROL);
    assert!(!h.program().show_password());

    let toggle = h.find_id(w, "askpass-toggle-show").expect("show/hide toggle");
    h.click(w, toggle.center());
    assert!(h.program().show_password());
    assert_eq!(h.focused_name(w).as_deref(), Some("askpass-secret"), "focus returns to password field");

    // Even while revealed, copy/cut/selection/inspection must not leak the secret.
    h.platform.clipboard = None;
    h.platform.primary = None;
    h.key(w, Key::Character("a".into()), Modifiers::CONTROL);
    h.command(w, 'c');
    h.command(w, 'x');
    assert_eq!(h.platform.clipboard, None);
    assert_eq!(h.platform.primary, None);
    assert_eq!(h.selection(w), None);
    let inspected = h.inspected(w);
    let field = inspected.iter().find(|e| e["name"] == "askpass-secret").expect("password field");
    assert_eq!(field["role"], "passwordinput");
    assert!(field.get("text").is_none() && field.get("value").is_none());

    // Ctrl+U clears the password cleanly.
    h.key(w, Key::Character("u".into()), Modifiers::CONTROL);
    h.named(w, NamedKey::Enter, Modifiers::NONE);
    assert!(h.platform.quit);
    let mut out = Vec::new();
    let code = write_outcome(h.program_mut().take_outcome(), &mut out);
    assert_eq!(code, ExitCode::SUCCESS);
    assert_eq!(out, b"\n");
}

#[test]
fn password_mode_escape_cancel_and_window_close_abort_without_stdout() {
    // Escape cancels.
    let (mut h, w) = launch(&["Passphrase:"], None);
    h.type_text(w, "do-not-print");
    h.named(w, NamedKey::Escape, Modifiers::NONE);
    assert!(h.platform.quit);
    assert_eq!(h.program().outcome(), &Outcome::Cancelled);
    let mut out = Vec::new();
    assert_eq!(write_outcome(h.program_mut().take_outcome(), &mut out), ExitCode::FAILURE);
    assert!(out.is_empty());

    // Cancel button cancels.
    let (mut h, w) = launch(&["Passphrase:"], None);
    h.type_text(w, "do-not-print");
    let cancel = h.find_id(w, "askpass-cancel").expect("Cancel button");
    h.click(w, cancel.center());
    assert!(h.platform.quit);
    assert_eq!(h.program().outcome(), &Outcome::Cancelled);
    out.clear();
    assert_eq!(write_outcome(h.program_mut().take_outcome(), &mut out), ExitCode::FAILURE);
    assert!(out.is_empty());

    // Window close cancels.
    let (mut h, w) = launch(&["Passphrase:"], None);
    h.type_text(w, "do-not-print");
    h.request_close(w);
    assert!(h.platform.quit);
    assert_eq!(h.program().outcome(), &Outcome::Cancelled);
    out.clear();
    assert_eq!(write_outcome(h.program_mut().take_outcome(), &mut out), ExitCode::FAILURE);
    assert!(out.is_empty());
}

#[test]
fn confirm_mode_has_no_password_field_and_honors_yes_no_escape() {
    // Yes via Enter.
    let (mut h, w) = launch(&["Allow use of key id_ed25519?"], Some("confirm"));
    assert!(h.find_id(w, "askpass-secret").is_none(), "confirm mode has no password input");
    assert!(h.find_id(w, "askpass-confirm").is_some());
    assert!(h.find_id(w, "askpass-cancel").is_some());
    h.named(w, NamedKey::Enter, Modifiers::NONE);
    assert!(h.platform.quit);
    assert_eq!(h.program().outcome(), &Outcome::Confirmed);
    let mut out = Vec::new();
    assert_eq!(write_outcome(h.program_mut().take_outcome(), &mut out), ExitCode::SUCCESS);
    assert!(out.is_empty());

    // No button.
    let (mut h, w) = launch(&["Allow use of key id_ed25519?"], Some("confirm"));
    let no = h.find_id(w, "askpass-cancel").expect("No button");
    h.click(w, no.center());
    assert!(h.platform.quit);
    assert_eq!(h.program().outcome(), &Outcome::Cancelled);
    out.clear();
    assert_eq!(write_outcome(h.program_mut().take_outcome(), &mut out), ExitCode::FAILURE);
    assert!(out.is_empty());

    // Escape cancels.
    let (mut h, w) = launch(&["Allow use of key id_ed25519?"], Some("confirm"));
    h.named(w, NamedKey::Escape, Modifiers::NONE);
    assert!(h.platform.quit);
    assert_eq!(h.program().outcome(), &Outcome::Cancelled);
}

#[test]
fn info_none_mode_has_only_ok_and_handles_enter_and_escape() {
    let (mut h, w) = launch(&["Confirm user presence for key ED25519-SK"], Some("none"));
    assert!(h.find_id(w, "askpass-secret").is_none(), "none mode has no password input");
    assert!(h.find_id(w, "askpass-cancel").is_none(), "none mode has no Cancel button");
    assert!(h.find_id(w, "askpass-ok").is_some());
    h.named(w, NamedKey::Enter, Modifiers::NONE);
    assert!(h.platform.quit);
    assert_eq!(h.program().outcome(), &Outcome::Confirmed);
    let mut out = Vec::new();
    assert_eq!(write_outcome(h.program_mut().take_outcome(), &mut out), ExitCode::SUCCESS);
    assert!(out.is_empty());

    // Escape aborts with non-zero exit and no stdout.
    let (mut h, w) = launch(&["Confirm user presence for key ED25519-SK"], Some("none"));
    h.named(w, NamedKey::Escape, Modifiers::NONE);
    assert!(h.platform.quit);
    assert_eq!(h.program().outcome(), &Outcome::Cancelled);
    out.clear();
    assert_eq!(write_outcome(h.program_mut().take_outcome(), &mut out), ExitCode::FAILURE);
    assert!(out.is_empty());
}

#[test]
fn app_id_matches_compositor_auth_prompt_identity() {
    assert_eq!(APP_ID, "org.aizome.Askpass");
}
