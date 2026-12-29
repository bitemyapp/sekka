//! Integration tests for the sidebar gear popup menu, 5-button bottom strip,
//! universal Back button takeover, and the full-pane Git Activity page.

mod common;

use aizome_kit::testing::Harness;
use aizome_kit::theme::{Appearance, ThemeChoice};
use tasuke_window::app::{Msg, Page, Tasuke};
use tasuke_window::git::GitActivityFilter;

fn harness_from(app: Tasuke) -> Harness<Tasuke> {
    Harness::with(app, Appearance { theme: ThemeChoice::Day, ..Appearance::default() }, false)
}

#[test]
fn gear_popup_navigates_and_every_page_turns_bottom_strip_into_back() {
    let mut h = harness_from(Tasuke::fixture("home").expect("home fixture"));
    let w = h.window();
    let Page::Conversation(start_conv) = h.program().page else {
        panic!("expected initial conversation");
    };

    // By default the 5-button bottom strip is visible and the gear menu is closed.
    assert!(!h.program().settings_menu_open);
    assert!(h.find_id(w, "sidebar-bar-settings").is_some());
    assert!(h.find_id(w, "sidebar-bar-git-activity").is_some());
    assert!(h.find_id(w, "sidebar-bar-issues").is_some());
    assert!(h.find_id(w, "sidebar-bar-usage").is_some());
    assert!(h.find_id(w, "sidebar-bar-git-rail").is_some());
    assert!(h.find_id(w, "sidebar-settings-menu").is_none());
    assert!(h.find_id(w, "sidebar-back").is_none());

    // Clicking the gear toggles the popup open and closed.
    let gear = h.find_id(w, "sidebar-bar-settings").expect("gear button");
    h.click(w, gear.center());
    assert!(h.program().settings_menu_open);
    assert!(h.find_id(w, "sidebar-settings-menu").is_some());

    let gear = h.find_id(w, "sidebar-bar-settings").expect("gear button");
    h.click(w, gear.center());
    assert!(!h.program().settings_menu_open);
    assert!(h.find_id(w, "sidebar-settings-menu").is_none());

    // Clicking every item in the gear menu opens that page, closes the popup,
    // and replaces the bottom strip with Back; clicking Back returns to start_conv.
    for (label, expected) in [
        ("Projects", Page::Projects),
        ("Machines", Page::Machines),
        ("Models", Page::Models),
        ("Tools", Page::Tools),
        ("Prompt", Page::Prompt),
        ("Voice & HUD", Page::Voice),
        ("Memory", Page::Memory),
    ] {
        let gear = h.find_id(w, "sidebar-bar-settings").expect("gear button");
        h.click(w, gear.center());
        assert!(h.program().settings_menu_open, "popup open before {label}");
        assert!(h.click_text(w, label), "click popup item {label}");
        assert_eq!(h.program().page, expected, "navigated to {label}");
        assert!(!h.program().settings_menu_open, "popup closed after {label}");
        assert!(h.find_id(w, "sidebar-bar-settings").is_none(), "strip replaced on {label}");
        let back = h.find_id(w, "sidebar-back").unwrap_or_else(|| panic!("Back button on {label}"));
        h.click(w, back.center());
        assert_eq!(h.program().page, Page::Conversation(start_conv), "Back from {label}");
        assert!(h.find_id(w, "sidebar-back").is_none());
        assert!(h.find_id(w, "sidebar-bar-settings").is_some());
    }

    // Usage / Limits button in the bottom strip also turns into Back.
    let usage = h.find_id(w, "sidebar-bar-usage").expect("usage button");
    h.click(w, usage.center());
    assert_eq!(h.program().page, Page::Usage);
    assert!(h.find_id(w, "sidebar-bar-usage").is_none());
    let back = h.find_id(w, "sidebar-back").expect("Back on Usage");
    h.click(w, back.center());
    assert_eq!(h.program().page, Page::Conversation(start_conv));
    assert!(h.find_id(w, "sidebar-bar-usage").is_some());
}

#[test]
fn git_activity_button_opens_activity_page_and_fifth_button_toggles_git_rail() {
    let mut app = common::git_rail_app();
    app.git_rail.open = false;
    let mut h = harness_from(app);
    let w = h.window();
    let Page::Conversation(start_conv) = h.program().page else {
        panic!("expected initial conversation");
    };
    h.resize(w, aizome_kit::Size::new(1360.0, 820.0));

    // The 5th button toggles the right-side Git visualizer rail on and off.
    let rail_btn = h.find_id(w, "sidebar-bar-git-rail").expect("git rail button");
    h.click(w, rail_btn.center());
    assert!(h.program().git_rail.open);
    assert_eq!(h.program().page, Page::Conversation(start_conv));
    assert!(h.find_id(w, "git-rail-tab-project").is_some());

    // Clicking the 2nd button opens Page::GitActivity, hides the rail, and turns
    // the bottom strip into Back.
    let activity_btn = h.find_id(w, "sidebar-bar-git-activity").expect("git activity button");
    h.click(w, activity_btn.center());
    assert_eq!(h.program().page, Page::GitActivity);
    assert!(!h.program().git_rail.open);
    assert!(h.find_id(w, "sidebar-back").is_some());
    assert!(h.find_id(w, "sidebar-bar-git-activity").is_none());

    let texts = h.texts(w);
    assert!(texts.iter().any(|t| t == "Git Activity"), "{texts:?}");
    assert!(texts.iter().any(|t| t.contains("Add slim right Git visualizer rail")), "{texts:?}");
    assert!(texts.iter().any(|t| t.contains("slim quiet rail layout")), "{texts:?}");
    assert!(texts.iter().any(|t| t == "Fix failing CI"), "{texts:?}");

    // Filter tabs narrow the page cleanly.
    h.send(Msg::GitActivityFilter(GitActivityFilter::Changes));
    let changes_texts = h.texts(w);
    assert!(changes_texts.iter().any(|t| t.contains("ui/git_rail.rs")), "{changes_texts:?}");

    h.send(Msg::GitActivityFilter(GitActivityFilter::Commits));
    let commit_texts = h.texts(w);
    assert!(commit_texts.iter().any(|t| t == "9a3f21c"), "{commit_texts:?}");
    assert!(commit_texts.iter().any(|t| t == "51bc0d2"), "{commit_texts:?}");

    h.send(Msg::GitActivityFilter(GitActivityFilter::PullRequests));
    h.send(Msg::GitActivityQuery("531".into()));
    let pr_texts = h.texts(w);
    assert!(pr_texts.iter().any(|t| t == "#531"), "{pr_texts:?}");
    assert!(!pr_texts.iter().any(|t| t == "#528"), "{pr_texts:?}");

    // Clicking Back restores the previous conversation and the open Git rail.
    let back = h.find_id(w, "sidebar-back").expect("Back on Git Activity");
    h.click(w, back.center());
    assert_eq!(h.program().page, Page::Conversation(start_conv));
    assert!(h.program().git_rail.open);
    assert!(h.find_id(w, "sidebar-bar-git-activity").is_some());
    assert!(h.find_id(w, "sidebar-back").is_none());

    // Clicking the 5th button again closes the Git visualizer rail.
    let rail_btn = h.find_id(w, "sidebar-bar-git-rail").expect("git rail button");
    h.click(w, rail_btn.center());
    assert!(!h.program().git_rail.open);
}

#[test]
fn escape_respects_inline_cancel_in_projects_editor() {
    let mut h = harness_from(Tasuke::fixture("home").expect("home fixture"));
    let _w = h.window();
    h.send(Msg::Show(Page::Projects));
    assert!(h.program().sidebar_back_answers_escape());
    h.send(Msg::ProjectOpenNew);
    assert!(!h.program().sidebar_back_answers_escape());
    h.send(Msg::ProjectCancelEdit);
    assert!(h.program().sidebar_back_answers_escape());
}
