//! Messaging primitives added to `aizome-kit`:
//! - `Scroll`: `stick_to_bottom`, `scroll_to_bottom`, `preserve_top_prepend`, `on_edge_change`
//! - `TextEditor`: `submit_on_return`, `auto_height`, `on_escape`, `on_up_when_empty`, `on_paste_non_text`
//! - `Container`: `left_bar`
//! - Messaging Lucide icons (`CheckCheck`, `Paperclip`, `Smile`, `Reply`, `Forward`)

use aizome_kit::column;
use aizome_kit::prelude::*;
use aizome_kit::sidestep_ui::{Key, Modifiers, NamedKey};
use aizome_kit::testing::Harness;

struct ChatHarness {
    messages: Vec<String>,
    snap_token: u64,
    prepend_token: u64,
    edge_events: Vec<ScrollEdges>,
    composer: EditorContent,
    submitted: Vec<String>,
    escaped: usize,
    up_empty: usize,
    paste_non_text: usize,
}

#[derive(Clone, Debug)]
enum Msg {
    Append(String),
    Prepend(Vec<String>),
    SnapBottom,
    Edge(ScrollEdges),
    Edit(EditorAction),
    Submit,
    Escape,
    UpEmpty,
    PasteNonText,
}

impl ChatHarness {
    fn new(count: usize) -> Self {
        Self {
            messages: (0..count).map(|i| format!("Message #{i}")).collect(),
            snap_token: 0,
            prepend_token: 0,
            edge_events: Vec::new(),
            composer: EditorContent::new(""),
            submitted: Vec::new(),
            escaped: 0,
            up_empty: 0,
            paste_non_text: 0,
        }
    }
}

impl Program for ChatHarness {
    type Msg = Msg;

    fn info(&self) -> AppInfo {
        AppInfo::new("org.aizome.ChatTest", "ChatTest", "Test")
    }

    fn launched(&mut self, cx: &mut Cx<Msg>) {
        cx.open_window(WindowSpec::new("ChatTest").size(480.0, 360.0));
    }

    fn update(&mut self, msg: Msg, _cx: &mut Cx<Msg>) {
        match msg {
            Msg::Append(s) => self.messages.push(s),
            Msg::Prepend(mut older) => {
                older.append(&mut self.messages);
                self.messages = older;
                self.prepend_token += 1;
            }
            Msg::SnapBottom => self.snap_token += 1,
            Msg::Edge(e) => self.edge_events.push(e),
            Msg::Edit(a) => {
                self.composer.perform(a);
            }
            Msg::Submit => {
                let s = self.composer.text();
                self.submitted.push(s);
                self.composer = EditorContent::new("");
            }
            Msg::Escape => self.escaped += 1,
            Msg::UpEmpty => self.up_empty += 1,
            Msg::PasteNonText => self.paste_non_text += 1,
        }
    }

    fn view(&self, _w: WindowKey) -> Element<Msg> {
        let timeline = scroll(
            column(
                self.messages
                    .iter()
                    .enumerate()
                    .map(|(i, m)| {
                        container(
                            aizome_kit::row![icon(Icon::CheckCheck).size(12.0), text(m.clone()).height(24.0),]
                                .spacing(6.0),
                        )
                        .padding(6.0)
                        .fill(Tone::Chrome)
                        .left_bar(Edge::Focus, 3.0)
                        .key(i as u64)
                        .id(format!("msg-{m}"))
                        .into()
                    })
                    .collect(),
            )
            .spacing(4.0),
        )
        .stick_to_bottom(true)
        .scroll_to_bottom(self.snap_token)
        .preserve_top_prepend(self.prepend_token)
        .on_edge_change(Msg::Edge)
        .id("timeline");

        let composer = text_editor(&self.composer)
            .on_action(Msg::Edit)
            .submit_on_return(Msg::Submit)
            .on_escape(Msg::Escape)
            .on_up_when_empty(Msg::UpEmpty)
            .on_paste_non_text(Msg::PasteNonText)
            .auto_height(1, 4)
            .mono(false)
            .padding(8.0)
            .placeholder("Message")
            .id("composer");

        let toolbar_icons = aizome_kit::row![
            icon(Icon::Paperclip).size(14.0),
            icon(Icon::Smile).size(14.0),
            icon(Icon::Reply).size(14.0),
            icon(Icon::Forward).size(14.0),
        ]
        .spacing(4.0);

        column![timeline, toolbar_icons, composer].spacing(4.0).padding(8.0).into()
    }
}

#[test]
fn scroll_sticks_to_bottom_and_preserves_top_prepend() {
    let mut h = Harness::new(ChatHarness::new(40));
    let w = h.window();
    let tl = h.find_id(w, "timeline").expect("timeline rect");

    // Initial layout starts pinned to bottom: last message is inside the viewport.
    let last_r = h.find_id(w, "msg-Message #39").expect("last msg");
    assert!(
        last_r.y1 <= tl.y1 + 2.0 && last_r.y0 >= tl.y0,
        "last msg should be visible at bottom: {last_r:?} vs {tl:?}"
    );

    // Appending while pinned keeps the newly appended message at the bottom.
    h.send(Msg::Append("Latest".into()));
    let latest_r = h.find_id(w, "msg-Latest").expect("latest msg");
    assert!(latest_r.y1 <= tl.y1 + 2.0, "appended msg should stay pinned at bottom");

    // Scrolling up detaches from bottom and emits ScrollEdges { at_bottom: false, .. }.
    h.scroll(w, tl.center(), Vec2::new(0.0, -400.0));
    assert!(
        h.program().edge_events.iter().any(|e| !e.at_bottom && e.overflow_y),
        "expected edge event leaving bottom: {:?}",
        h.program().edge_events
    );
    let anchor_before = h.find_id(w, "msg-Message #25").expect("anchor before prepend");

    // Prepending older messages while scrolled up preserves anchor_before's screen position.
    let older = (0..10).map(|i| format!("Old #{i}")).collect();
    h.send(Msg::Prepend(older));
    let anchor_after = h.find_id(w, "msg-Message #25").expect("anchor after prepend");
    assert!(
        (anchor_before.y0 - anchor_after.y0).abs() <= 2.0,
        "prepend jumped viewport: before={anchor_before:?} after={anchor_after:?}"
    );

    // Explicit scroll_to_bottom snaps back to the bottom.
    h.send(Msg::SnapBottom);
    let latest_after = h.find_id(w, "msg-Latest").expect("latest after snap");
    assert!(latest_after.y1 <= tl.y1 + 2.0, "snap_to_bottom should show latest message");
}

#[test]
fn composer_submit_shift_enter_auto_height_and_shortcuts() {
    let mut h = Harness::new(ChatHarness::new(5));
    let w = h.window();
    let comp = h.find_id(w, "composer").expect("composer rect");
    let h1 = comp.height();
    h.click(w, comp.center());

    // ArrowUp while empty triggers on_up_when_empty.
    h.key(w, Key::Named(NamedKey::ArrowUp), Modifiers::default());
    assert_eq!(h.program().up_empty, 1);

    // Escape triggers on_escape.
    h.key(w, Key::Named(NamedKey::Escape), Modifiers::default());
    assert_eq!(h.program().escaped, 1);

    // Paste with empty text clipboard triggers on_paste_non_text.
    h.key(w, Key::Character("v".into()), Modifiers::SUPER);
    assert_eq!(h.program().paste_non_text, 1);

    // Type text + Shift+Enter grows height, plain Enter submits.
    h.key(w, Key::Character("hello".into()), Modifiers::default());
    h.key(w, Key::Named(NamedKey::Enter), Modifiers::SHIFT);
    h.key(w, Key::Character("world".into()), Modifiers::default());
    let h2 = h.find_id(w, "composer").expect("composer rect").height();
    assert!(h2 > h1, "auto_height should grow on second line: h1={h1} h2={h2}");

    // Add 5 more lines: height must clamp at max_lines (4).
    for _ in 0..5 {
        h.key(w, Key::Named(NamedKey::Enter), Modifiers::SHIFT);
        h.key(w, Key::Character("line".into()), Modifiers::default());
    }
    let h_max = h.find_id(w, "composer").expect("composer rect").height();
    assert!(h_max > h2 && h_max < 180.0, "auto_height should clamp at 4 lines: h_max={h_max}");

    // Plain Enter submits instead of inserting a newline.
    h.key(w, Key::Named(NamedKey::Enter), Modifiers::default());
    assert_eq!(h.program().submitted.len(), 1);
    assert!(h.program().submitted[0].starts_with("hello\nworld"));

    // Renders cleanly offscreen with left_bar and new icons.
    let img = h.render(w, 1.0);
    assert_eq!(img.pixel_size(), (480, 360));
}
