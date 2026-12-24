//! The pull request and issue a conversation last spoke of, found in its
//! text. The sidebar asks at every redraw for every conversation, so what
//! was found in each item is kept, and only text that's new is read.

use std::cell::RefCell;
use std::collections::HashMap;

use crate::app::{DetectedForgeRef, find_issue_link, find_pr_link};
use crate::transcript::{Body, Item};

/// What an item's text held when it was read.
struct Read {
    /// Where the text was and its length: an answer being written grows,
    /// and a tool's output can be put in place of another.
    text: (usize, usize),
    pr: Option<DetectedForgeRef>,
    issue: Option<DetectedForgeRef>,
}

/// What was found so far, by item. It's no part of what a transcript says:
/// a copy starts with nothing read, and any two are equal.
#[derive(Default)]
pub struct Links(RefCell<HashMap<u64, Read>>);

impl Links {
    /// The newest pull request linked to in `items`.
    pub fn pr(&self, items: &[Item]) -> Option<DetectedForgeRef> {
        self.newest(items, |r| r.pr.as_ref())
    }

    /// The newest issue linked to in `items`.
    pub fn issue(&self, items: &[Item]) -> Option<DetectedForgeRef> {
        self.newest(items, |r| r.issue.as_ref())
    }

    fn newest(&self, items: &[Item], which: impl Fn(&Read) -> Option<&DetectedForgeRef>) -> Option<DetectedForgeRef> {
        let mut read = self.0.borrow_mut();
        items.iter().rev().find_map(|item| {
            let text = match &item.body {
                Body::Answer(a) => a.text.as_str(),
                Body::User { text, .. } => text,
                Body::Tool(t) => &t.output.as_ref()?.text,
                _ => return None,
            };
            let at = (text.as_ptr() as usize, text.len());
            let look = || Read { text: at, pr: find_pr_link(text), issue: find_issue_link(text) };
            let r = read.entry(item.id).or_insert_with(look);
            if r.text != at {
                *r = look();
            }
            which(r).cloned()
        })
    }
}

impl Clone for Links {
    fn clone(&self) -> Links {
        Links::default()
    }
}

impl PartialEq for Links {
    fn eq(&self, _: &Links) -> bool {
        true
    }
}

impl std::fmt::Debug for Links {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Links")
    }
}
