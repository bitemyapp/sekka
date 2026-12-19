//! Native Wayland `SSH_ASKPASS` / `GIT_ASKPASS` / `sudo -A` dialog for Aizome.
//!
//! Honors the OpenSSH askpass contract:
//! - Optional prompt message in `argv[1]` (multiple arguments joined with a
//!   space, falling back to a mode-appropriate default when omitted or blank).
//! - `SSH_ASKPASS_PROMPT`:
//!   - `confirm` -> Yes/No confirmation returning exit 0 or non-zero with no
//!     password input and nothing written to stdout.
//!   - `none` -> informational OK dialog returning exit 0 on confirmation or
//!     non-zero on cancel/close, with no password input and nothing written to
//!     stdout.
//!   - unset / anything else -> masked password input with clipboard paste
//!     (`Ctrl+V`, `Ctrl+Shift+V`, `❖V`, `Shift+Insert`, or right-click Paste),
//!     show/hide toggle without disabling secret protections, Enter to submit
//!     (`password\n` to stdout, exit 0), and Escape / Cancel / window close to
//!     abort (non-zero exit, nothing written to stdout).
//! - Secrets are never logged, never formatted into debug strings, never copied
//!   or published to clipboard/primary selection, and zeroized on drop/exit.

use std::ffi::OsStr;
use std::fmt;
use std::io::Write;
use std::process::ExitCode;
use std::rc::Rc;

use aizome_kit::Constraints;
use aizome_kit::element::{AnyMsg, MsgFn};
use aizome_kit::prelude::*;
use aizome_kit::sidestep_ui::{Key, KeyEvent, NamedKey};
use aizome_kit::widget::{Event, EventCx, FocusRing, Focusable, LayoutCx, Status, Widget};
use aizome_kit::{column, row};
use zeroize::{Zeroize, Zeroizing};

/// Application ID recognized by Aizome's compositor as an authentication prompt
/// so it floats above ordinary/fullscreen windows and keeps keyboard focus.
pub const APP_ID: &str = "org.aizome.Askpass";

const DIALOG_WIDTH: f64 = 440.0;
const FIELD_ID: &str = "askpass-secret";
const TOGGLE_SHOW_ID: &str = "askpass-toggle-show";
const CANCEL_ID: &str = "askpass-cancel";
const CONFIRM_ID: &str = "askpass-confirm";
const OK_ID: &str = "askpass-ok";

/// Mode selected by `SSH_ASKPASS_PROMPT`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PromptMode {
    /// Default / unset: masked password or passphrase prompt.
    #[default]
    Password,
    /// `SSH_ASKPASS_PROMPT=confirm`: Yes/No confirmation without password entry.
    Confirm,
    /// `SSH_ASKPASS_PROMPT=none`: informational notice with an OK button.
    Info,
}

impl PromptMode {
    /// Parse `SSH_ASKPASS_PROMPT` following OpenSSH conventions.
    pub fn from_env_value(value: Option<&str>) -> PromptMode {
        match value.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            Some("confirm") => PromptMode::Confirm,
            Some("none") => PromptMode::Info,
            _ => PromptMode::Password,
        }
    }

    /// Window title and header label for this prompt mode.
    pub fn title(self) -> &'static str {
        match self {
            PromptMode::Password => "Authentication Required",
            PromptMode::Confirm => "Confirmation Required",
            PromptMode::Info => "Authentication Notice",
        }
    }

    /// Default prompt text when the caller omits `argv[1]` or passes blanks.
    pub fn default_prompt(self) -> &'static str {
        match self {
            PromptMode::Password => "Enter passphrase or password:",
            PromptMode::Confirm => "Do you want to continue?",
            PromptMode::Info => "Continue to proceed.",
        }
    }

    fn icon(self) -> Icon {
        match self {
            PromptMode::Password => Icon::KeyRound,
            PromptMode::Confirm => Icon::CircleAlert,
            PromptMode::Info => Icon::Info,
        }
    }
}

/// Parsed askpass invocation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub mode: PromptMode,
    pub prompt: String,
}

impl Request {
    /// Parse argv (excluding `argv[0]`) and `SSH_ASKPASS_PROMPT`.
    pub fn parse<I, S>(args: I, askpass_prompt_env: Option<&str>) -> Request
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mode = PromptMode::from_env_value(askpass_prompt_env);
        let raw = args.into_iter().map(|a| a.as_ref().to_string_lossy().into_owned()).collect::<Vec<_>>().join(" ");
        let sanitized = sanitize_prompt(&raw);
        let prompt = if sanitized.trim().is_empty() { mode.default_prompt().to_owned() } else { sanitized };
        Request { mode, prompt }
    }

    /// Read the request from the process's arguments and environment.
    pub fn from_process() -> Request {
        let env_prompt = std::env::var("SSH_ASKPASS_PROMPT").ok();
        Self::parse(std::env::args_os().skip(1), env_prompt.as_deref())
    }

    /// Estimate a compact, comfortable dialog height for this prompt.
    pub fn window_size(&self) -> (f64, f64) {
        let wrapped_lines = estimate_lines(&self.prompt, 54);
        let prompt_height = (wrapped_lines as f64 * 19.0).clamp(24.0, 124.0);
        let chrome = match self.mode {
            PromptMode::Password => 168.0,
            PromptMode::Confirm | PromptMode::Info => 126.0,
        };
        (DIALOG_WIDTH, chrome + prompt_height)
    }
}

/// Sanitize untrusted prompt text for display: keep newlines and printable
/// characters, normalize CRLF/CR to LF and tabs to spaces, and drop other
/// control characters (such as NUL or terminal escapes).
pub fn sanitize_prompt(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push('\n');
            }
            '\n' => out.push('\n'),
            '\t' => out.push(' '),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.trim_matches('\n').to_owned()
}

fn estimate_lines(text: &str, chars_per_line: usize) -> usize {
    let width = chars_per_line.max(1);
    text.split('\n').map(|line| line.chars().count().div_ceil(width).max(1)).sum::<usize>().max(1)
}

/// Zeroizing wrapper for secret text that never reveals its contents in `Debug`.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SecretText(Zeroizing<String>);

impl SecretText {
    pub fn new(value: String) -> SecretText {
        SecretText(Zeroizing::new(value))
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn clear(&mut self) {
        self.0.zeroize();
    }
}

impl fmt::Debug for SecretText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretText(\"[REDACTED]\")")
    }
}

impl Drop for SecretText {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// Result of running the askpass dialog.
#[derive(PartialEq, Eq)]
pub enum Outcome {
    /// User submitted a password/passphrase (empty submissions are permitted).
    Password(SecretText),
    /// User confirmed a `confirm` or `none` prompt.
    Confirmed,
    /// User cancelled via Escape, Cancel/No, or closing the window.
    Cancelled,
}

impl Outcome {
    /// Wipe any held secret in place and replace with `Outcome::Cancelled`.
    pub fn zeroize_and_cancel(&mut self) {
        if let Outcome::Password(secret) = self {
            secret.clear();
        }
        *self = Outcome::Cancelled;
    }
}

impl fmt::Debug for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Outcome::Password(_) => f.write_str("Outcome::Password(\"[REDACTED]\")"),
            Outcome::Confirmed => f.write_str("Outcome::Confirmed"),
            Outcome::Cancelled => f.write_str("Outcome::Cancelled"),
        }
    }
}

impl Drop for Outcome {
    fn drop(&mut self) {
        if let Outcome::Password(secret) = self {
            secret.clear();
        }
    }
}

/// Apply the `SSH_ASKPASS` stdout + exit-code contract to `outcome`, zeroizing
/// any secret immediately after writing.
pub fn write_outcome(mut outcome: Outcome, out: &mut impl Write) -> ExitCode {
    let code = match &mut outcome {
        Outcome::Password(secret) => {
            let written =
                out.write_all(secret.as_bytes()).and_then(|()| out.write_all(b"\n")).and_then(|()| out.flush());
            secret.clear();
            if written.is_ok() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
        }
        Outcome::Confirmed => ExitCode::SUCCESS,
        Outcome::Cancelled => ExitCode::FAILURE,
    };
    drop(outcome);
    code
}

/// Messages handled by [`Askpass`].
#[derive(Clone)]
pub enum Msg {
    Edit(SecretText),
    Clear,
    ToggleShow,
    Submit,
    Cancel,
}

impl fmt::Debug for Msg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Msg::Edit(_) => f.write_str("Msg::Edit(\"[REDACTED]\")"),
            Msg::Clear => f.write_str("Msg::Clear"),
            Msg::ToggleShow => f.write_str("Msg::ToggleShow"),
            Msg::Submit => f.write_str("Msg::Submit"),
            Msg::Cancel => f.write_str("Msg::Cancel"),
        }
    }
}

/// Native Wayland askpass program built on `aizome-kit` and `aizome-theme`.
pub struct Askpass {
    request: Request,
    secret: SecretText,
    show_password: bool,
    outcome: Outcome,
}

impl fmt::Debug for Askpass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Askpass")
            .field("request", &self.request)
            .field("secret", &"[REDACTED]")
            .field("show_password", &self.show_password)
            .field("outcome", &self.outcome)
            .finish()
    }
}

impl Drop for Askpass {
    fn drop(&mut self) {
        self.secret.clear();
        self.outcome.zeroize_and_cancel();
    }
}

impl Askpass {
    pub fn new(request: Request) -> Askpass {
        Askpass { request, secret: SecretText::default(), show_password: false, outcome: Outcome::Cancelled }
    }

    pub fn request(&self) -> &Request {
        &self.request
    }

    pub fn show_password(&self) -> bool {
        self.show_password
    }

    pub fn outcome(&self) -> &Outcome {
        &self.outcome
    }

    /// Take the final outcome out of the program before dropping it.
    pub fn take_outcome(&mut self) -> Outcome {
        self.secret.clear();
        std::mem::replace(&mut self.outcome, Outcome::Cancelled)
    }

    fn field_context_menu() -> Menu<Msg> {
        Menu::new("")
            .item(MenuItem::role_item("Paste", MenuRole::Paste))
            .item(MenuItem::role_item("Select All", MenuRole::SelectAll))
    }
}

impl Program for Askpass {
    type Msg = Msg;

    fn info(&self) -> AppInfo {
        AppInfo::new(APP_ID, "Authentication", "Credential Prompt").icon(self.request.mode.icon())
    }

    fn menus_to_shell(&self) -> bool {
        false
    }

    fn menus(&self) -> MenuBar<Msg> {
        let mut bar = MenuBar::new().with_menu(
            Menu::new("Authentication")
                .item(MenuItem::new("Cancel", Msg::Cancel).shortcut(Shortcut::cmd('w')))
                .item(MenuItem::new("Quit", Msg::Cancel).shortcut(Shortcut::cmd('q'))),
        );
        if self.request.mode == PromptMode::Password {
            // Expose Paste and Select All only; never Copy or Cut.
            bar = bar.with_menu(
                Menu::new("Edit")
                    .item(MenuItem::role_item("Paste", MenuRole::Paste).shortcut(Shortcut::cmd('v')))
                    .item(MenuItem::role_item("Select All", MenuRole::SelectAll).shortcut(Shortcut::cmd('a'))),
            );
        }
        bar
    }

    fn launched(&mut self, cx: &mut Cx<Msg>) {
        let (width, height) = self.request.window_size();
        cx.open_window(WindowSpec::new(self.request.mode.title()).utility().size(width, height).resizable(false));
        let focus_id = match self.request.mode {
            PromptMode::Password => FIELD_ID,
            PromptMode::Confirm => CONFIRM_ID,
            PromptMode::Info => OK_ID,
        };
        cx.focus(focus_id);
    }

    fn close_requested(&mut self, _window: WindowKey, cx: &mut Cx<Msg>) -> bool {
        self.secret.clear();
        self.outcome.zeroize_and_cancel();
        cx.quit();
        true
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx<Msg>) {
        match msg {
            Msg::Edit(next) => {
                self.secret.clear();
                self.secret = next;
            }
            Msg::Clear => {
                self.secret.clear();
            }
            Msg::ToggleShow => {
                self.show_password = !self.show_password;
                cx.focus(FIELD_ID);
            }
            Msg::Submit => {
                self.outcome = match self.request.mode {
                    PromptMode::Password => {
                        let submitted = std::mem::take(&mut self.secret);
                        Outcome::Password(submitted)
                    }
                    PromptMode::Confirm | PromptMode::Info => Outcome::Confirmed,
                };
                cx.quit();
            }
            Msg::Cancel => {
                self.secret.clear();
                self.outcome.zeroize_and_cancel();
                cx.quit();
            }
        }
    }

    fn view(&self, _window: WindowKey) -> Element<Msg> {
        let header = row![
            icon(self.request.mode.icon()).size(18.0).role(Role::Accent),
            text(self.request.mode.title()).semibold().size(15.0),
        ]
        .spacing(8.0)
        .align(Align::Center);

        let prompt_body =
            scroll(text(self.request.prompt.as_str()).wrap().role(Role::Text2).width(Fill)).width(Fill).height(Fill);

        let mut content = column![header, prompt_body].spacing(12.0).padding(20.0).width(Fill).height(Fill);

        if self.request.mode == PromptMode::Password {
            let field = text_field(self.secret.as_str())
                .password()
                .reveal(self.show_password)
                .placeholder("Passphrase or password")
                .id(FIELD_ID)
                .on_change(|value| Msg::Edit(SecretText::new(value)))
                .on_submit(Msg::Submit)
                .width(Fill);
            let field = context_menu(field, Self::field_context_menu()).width(Fill);

            let toggle_label = if self.show_password { "Hide password" } else { "Show password" };
            let toggle = icon_button(if self.show_password { Icon::EyeOff } else { Icon::Eye })
                .id(TOGGLE_SHOW_ID)
                .tooltip(toggle_label)
                .label(toggle_label)
                .on_press(Msg::ToggleShow);

            content = content.push(row![field, toggle].spacing(6.0).width(Fill));
        }

        let actions = match self.request.mode {
            PromptMode::Password => row![
                spacer(),
                button("Cancel").cancel().id(CANCEL_ID).on_press(Msg::Cancel),
                button("OK").default().id(OK_ID).on_press(Msg::Submit),
            ]
            .spacing(8.0)
            .width(Fill),
            PromptMode::Confirm => row![
                spacer(),
                button("No").cancel().id(CANCEL_ID).on_press(Msg::Cancel),
                button("Yes").default().id(CONFIRM_ID).on_press(Msg::Submit),
            ]
            .spacing(8.0)
            .width(Fill),
            PromptMode::Info => {
                row![spacer(), button("OK").default().id(OK_ID).on_press(Msg::Submit),].spacing(8.0).width(Fill)
            }
        };

        content = content.push(actions);

        let is_password = self.request.mode == PromptMode::Password;
        on_key(content, move |k| match &k.key {
            Key::Named(NamedKey::Escape) => Some(Msg::Cancel),
            Key::Character(c)
                if is_password
                    && k.modifiers.control()
                    && !k.modifiers.super_key()
                    && !k.modifiers.alt()
                    && c.eq_ignore_ascii_case("u") =>
            {
                Some(Msg::Clear)
            }
            _ => None,
        })
        .width(Fill)
        .height(Fill)
    }
}

type KeyMap = Rc<dyn Fn(&KeyEvent) -> Option<AnyMsg>>;

fn on_key<Msg: Send + 'static>(
    child: impl Into<Element<Msg>>,
    f: impl Fn(&KeyEvent) -> Option<Msg> + 'static,
) -> Element<Msg> {
    let map: KeyMap = Rc::new(move |k| f(k).map(|m| Box::new(m) as AnyMsg));
    Element::new(KeyWrapper { map }, vec![child.into()])
}

struct KeyWrapper {
    map: KeyMap,
}

impl Widget for KeyWrapper {
    fn name(&self) -> &'static str {
        "askpass-keys"
    }

    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        if cx.child_count() == 0 {
            return bc.min;
        }
        let s = cx.layout_child(0, bc);
        cx.place_child(0, Point::ZERO);
        bc.constrain(s)
    }

    fn focusable(&self) -> Focusable {
        Focusable::No
    }

    fn focus_ring(&self) -> FocusRing {
        FocusRing::Never
    }

    fn event(&mut self, cx: &mut EventCx, event: &Event) -> Status {
        match event {
            Event::Key(k) if k.pressed => match (self.map)(k) {
                Some(msg) => {
                    let cell = std::cell::RefCell::new(Some(msg));
                    cx.emit(&MsgFn::from_fn(move || cell.borrow_mut().take().expect("once")));
                    Status::Handled
                }
                None => Status::Ignored,
            },
            _ => Status::Ignored,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

    #[test]
    fn parses_ssh_askpass_prompt_modes() {
        assert_eq!(PromptMode::from_env_value(None), PromptMode::Password);
        assert_eq!(PromptMode::from_env_value(Some("")), PromptMode::Password);
        assert_eq!(PromptMode::from_env_value(Some("other")), PromptMode::Password);
        assert_eq!(PromptMode::from_env_value(Some("confirm")), PromptMode::Confirm);
        assert_eq!(PromptMode::from_env_value(Some(" CONFIRM ")), PromptMode::Confirm);
        assert_eq!(PromptMode::from_env_value(Some("none")), PromptMode::Info);
        assert_eq!(PromptMode::from_env_value(Some("None\n")), PromptMode::Info);
    }

    #[test]
    fn parses_prompt_arguments_and_defaults() {
        let omitted = Request::parse(Vec::<&str>::new(), None);
        assert_eq!(omitted.mode, PromptMode::Password);
        assert_eq!(omitted.prompt, PromptMode::Password.default_prompt());

        let blank = Request::parse(["   \n\t "], Some("confirm"));
        assert_eq!(blank.mode, PromptMode::Confirm);
        assert_eq!(blank.prompt, PromptMode::Confirm.default_prompt());

        let info_default = Request::parse(Vec::<&str>::new(), Some("none"));
        assert_eq!(info_default.mode, PromptMode::Info);
        assert_eq!(info_default.prompt, PromptMode::Info.default_prompt());

        // Prompts starting with '-' must be displayed verbatim, never treated as flags.
        let dash = Request::parse(["- Enter passphrase:"], None);
        assert_eq!(dash.prompt, "- Enter passphrase:");

        // Multiple arguments join cleanly.
        let multi = Request::parse(["Password", "for", "alice@example.com:"], None);
        assert_eq!(multi.prompt, "Password for alice@example.com:");
    }

    #[test]
    fn sanitizes_control_characters_while_preserving_multiline_prompts() {
        let host_prompt = "The authenticity of host 'example.com' can't be established.\r\n\
                           ED25519 key fingerprint is SHA256:abc.\n\
                           \x1b[31mAre\t you\0 sure?\x07\n";
        let req = Request::parse([host_prompt], Some("confirm"));
        assert_eq!(
            req.prompt,
            "The authenticity of host 'example.com' can't be established.\n\
             ED25519 key fingerprint is SHA256:abc.\n\
             [31mAre  you sure?"
        );
    }

    #[test]
    fn stdout_and_exit_code_contract() {
        let mut buf = Vec::new();
        let code = write_outcome(Outcome::Password(SecretText::new("hunter2".into())), &mut buf);
        assert_eq!(code, ExitCode::SUCCESS);
        assert_eq!(buf, b"hunter2\n");

        // Empty submission writes a single newline and exits 0 (distinct from cancel).
        buf.clear();
        let code = write_outcome(Outcome::Password(SecretText::new(String::new())), &mut buf);
        assert_eq!(code, ExitCode::SUCCESS);
        assert_eq!(buf, b"\n");

        buf.clear();
        let code = write_outcome(Outcome::Confirmed, &mut buf);
        assert_eq!(code, ExitCode::SUCCESS);
        assert!(buf.is_empty());

        buf.clear();
        let code = write_outcome(Outcome::Cancelled, &mut buf);
        assert_eq!(code, ExitCode::FAILURE);
        assert!(buf.is_empty());
    }

    #[test]
    fn broken_stdout_returns_failure_without_panicking() {
        struct FailingWriter;
        impl Write for FailingWriter {
            fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
                Err(io::Error::new(io::ErrorKind::BrokenPipe, "closed"))
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let code = write_outcome(Outcome::Password(SecretText::new("secret".into())), &mut FailingWriter);
        assert_eq!(code, ExitCode::FAILURE);
    }

    #[test]
    fn debug_formatting_never_leaks_secret_values() {
        let needle = "super-secret-passphrase-98765";
        let secret = SecretText::new(needle.into());
        let msg = Msg::Edit(secret.clone());
        let outcome = Outcome::Password(secret.clone());
        let mut app = Askpass::new(Request::parse(["Passphrase:"], None));
        app.secret = secret.clone();

        for rendered in [format!("{secret:?}"), format!("{msg:?}"), format!("{outcome:?}"), format!("{app:?}")] {
            assert!(!rendered.contains(needle), "Debug leaked secret: {rendered}");
            assert!(rendered.contains("REDACTED"), "expected redaction marker: {rendered}");
        }
    }

    #[test]
    fn secret_clear_zeroizes_underlying_buffer() {
        let mut secret = SecretText::new("s3cr3t-value".into());
        assert_eq!(secret.as_str(), "s3cr3t-value");
        secret.clear();
        assert!(secret.is_empty());
        assert_eq!(secret.as_bytes(), b"");
    }
}
