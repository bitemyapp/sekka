//! The system prompt, what Tasuke is told before every conversation: the
//! words built in, or the person's own, written here and gone back from.

use aizome_kit::prelude::*;
use tasuke_models::prompt::BUILT_IN;

use crate::app::{Backend, Msg, Tasuke};

/// The prompt as it's being written, and as it's kept.
pub struct Prompt {
    pub text: EditorContent,
    /// The person's own, if that's what is used.
    pub own: Option<String>,
    /// What was just done with it, or what went wrong.
    pub notice: Option<Result<String, String>>,
    /// The person's own words, to have back after going back from them.
    pub undo: Option<String>,
    /// What Tasuke adds after it in a new conversation: what each part is
    /// about, and its words.
    pub added: Vec<(String, String)>,
}

impl Default for Prompt {
    fn default() -> Prompt {
        Prompt { text: EditorContent::new(BUILT_IN), own: None, notice: None, undo: None, added: Vec::new() }
    }
}

impl Prompt {
    /// The words that are used.
    pub fn kept(&self) -> &str {
        self.own.as_deref().unwrap_or(BUILT_IN)
    }

    /// What's written here that isn't kept yet.
    pub fn unsaved(&self) -> Option<String> {
        let text = self.text.text();
        (text.trim() != self.kept().trim()).then(|| text.trim().to_owned())
    }

    /// Have `own` be what's kept, and show it.
    pub(crate) fn have(&mut self, own: Option<String>) {
        self.own = own;
        self.text = EditorContent::new(self.kept());
    }
}

/// What's read for the page: the prompt kept, and what's added to it.
#[derive(Clone, Debug)]
pub struct PromptRead {
    pub own: Result<Option<String>, String>,
    pub added: Vec<(String, String)>,
}

#[derive(Clone, Debug)]
pub enum Act {
    Write(EditorAction),
    Save,
    /// Leave what was written, for what's kept.
    StartOver,
    /// Go back to the built-in words.
    UseBuiltIn,
    Undo,
    Read(Box<PromptRead>),
}

impl Tasuke {
    /// Read the prompt again: it may have been changed outside.
    pub(crate) fn read_prompt(&mut self, cx: &mut Cx<Msg>) {
        (self.prompt.notice, self.prompt.undo) = (None, None);
        #[cfg(feature = "live")]
        if let Backend::Live(env) = &self.backend {
            let (paths, tools) = (env.paths.clone(), self.tools_panel.config.clone());
            cx.spawn(move || Msg::Prompt(Act::Read(Box::new(crate::live::read_prompt(&paths, tools)))));
        }
        let _ = cx;
    }

    /// Keep `own` as the prompt, or the built-in one.
    fn keep_prompt(&mut self, own: Option<String>) -> bool {
        let kept: Result<(), String> = match &self.backend {
            Backend::Fixture => Ok(()),
            #[cfg(feature = "live")]
            Backend::Live(env) => crate::live::keep_prompt(env, own.as_deref()),
        };
        self.prompt.undo = None;
        match kept {
            Ok(()) => {
                self.prompt.have(own);
                true
            }
            Err(e) => {
                self.prompt.notice = Some(Err(format!("It couldn't be saved: {e}")));
                false
            }
        }
    }

    pub(crate) fn prompt_act(&mut self, act: Act) {
        match act {
            Act::Write(a) => {
                self.prompt.text.perform(a);
                // What was done is old news by now, unless it can be undone.
                if self.prompt.undo.is_none() {
                    self.prompt.notice = None;
                }
            }
            Act::Save => {
                let Some(text) = self.prompt.unsaved().filter(|t| !t.is_empty()) else { return };
                let own = (text != BUILT_IN).then_some(text);
                let mine = own.is_some();
                if self.keep_prompt(own) {
                    self.prompt.notice = Some(Ok(if mine {
                        "Saved. It's used from your next message.".into()
                    } else {
                        "That's the built-in one again, so it's used as such.".into()
                    }));
                }
            }
            Act::StartOver => {
                self.prompt.text = EditorContent::new(self.prompt.kept());
            }
            Act::UseBuiltIn => {
                // What's written and not saved is the latest of their words.
                let Some(saved) = self.prompt.own.clone() else { return };
                let words = self.prompt.unsaved().filter(|t| !t.is_empty() && t != BUILT_IN).unwrap_or(saved);
                if self.keep_prompt(None) {
                    self.prompt.notice = Some(Ok("Back to the built-in one, from your next message.".into()));
                    self.prompt.undo = Some(words);
                }
            }
            Act::Undo => {
                let Some(words) = self.prompt.undo.take() else { return };
                if self.keep_prompt(Some(words)) {
                    self.prompt.notice = Some(Ok("Yours is used again.".into()));
                }
            }
            Act::Read(read) => {
                let PromptRead { own, added } = *read;
                self.prompt.added = added;
                match own {
                    Ok(own) if own != self.prompt.own => {
                        // Not over what's being written.
                        if self.prompt.unsaved().is_some() {
                            self.prompt.own = own;
                        } else {
                            self.prompt.have(own);
                        }
                    }
                    Ok(_) => {}
                    Err(e) => {
                        self.prompt.notice =
                            Some(Err(format!("Yours couldn't be read, so the built-in one is used: {e}")));
                    }
                }
            }
        }
    }
}
