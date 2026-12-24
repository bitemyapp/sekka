//! Yukimi driven headlessly on the sample system: navigating, searching,
//! scrolling, and the try / install for me / install for everyone, remove,
//! update, go back and clean up flows, with stand-ins for Nix and the
//! helper that print what Nix would. Nothing here changes the machine.
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aizome_kit::WindowKey;
use aizome_kit::layout::{Point, Vec2};
use aizome_kit::sidestep_ui::{Key, Modifiers, NamedKey};
use aizome_kit::testing::Harness;
use aizome_yukimi::app::{Changes, Clock, Launch, Msg, Page, Runner, Source, Yukimi, launch_from_args};
use aizome_yukimi::job::Outcome;
use aizome_yukimi::ops::{Operation, Run, Step, SystemChange};

/// What a stand-in step prints: progress on its error output, as Nix's
/// `internal-json` log, and the helper's report.
const WORKS: &str = r#"echo '@nix {"action":"start","id":1,"level":0,"type":0,"text":"Building the new system","fields":[]}' >&2
echo '@nix {"action":"start","id":2,"level":4,"type":104,"text":"","fields":[]}' >&2
echo '@nix {"action":"result","id":2,"type":105,"fields":[1,1,0,0]}' >&2
echo 'building /nix/store/0123456789abcdfghijklmnpqrsvwxyz-gimp2-2.10.38.drv' >&2
echo '{"ok":true}'"#;

const FAILS: &str = r#"echo 'building the new system' >&2
echo '@nix {"action":"msg","level":0,"msg":"error: builder for gimp2 failed with exit code 1"}' >&2
exit 1"#;

const CHECKED: &str = r#"echo '{"source":"/nix/store/checked-source","lock":"/nix/store/checked.lock","builds":[]}'"#;

/// A step that runs `script` in place of Nix or the helper.
fn script(text: &'static str) -> Step {
    Box::new(move || {
        let mut command = std::process::Command::new("sh");
        command.args(["-c", text]);
        Ok(Some(Run { command, as_root: false }))
    })
}

/// The sample, with every operation it runs written down and run as
/// `script`.
fn sample(script_text: &'static str) -> (Harness<Yukimi>, WindowKey, Arc<Mutex<Vec<Operation>>>) {
    sample_with_check(script_text, CHECKED)
}

fn sample_with_check(
    script_text: &'static str,
    check: &'static str,
) -> (Harness<Yukimi>, WindowKey, Arc<Mutex<Vec<Operation>>>) {
    sample_of(aizome_yukimi::fixture::model(), script_text, check)
}

/// The sample made from `model`.
fn sample_of(
    model: aizome_yukimi::model::Model,
    script_text: &'static str,
    check: &'static str,
) -> (Harness<Yukimi>, WindowKey, Arc<Mutex<Vec<Operation>>>) {
    let ran = Arc::new(Mutex::new(Vec::new()));
    let seen = ran.clone();
    let model = Arc::new(model);
    let runner = Runner::Mock(Arc::new(move |op: &Operation| {
        seen.lock().unwrap().push(op.clone());
        vec![script(if matches!(op, Operation::CheckUpdate { .. }) { check } else { script_text })]
    }));
    let mut app = Yukimi::with(Source::Sample(model.clone()), runner, Clock::Fixed(aizome_yukimi::fixture::NOW, 21));
    app.check = Some(Arc::new(aizome_yukimi::fixture::check(&model)));
    app.index = Some(Arc::new(aizome_yukimi::fixture::index()));
    let h = Harness::new(app);
    let w = h.window();
    (h, w, ran)
}

/// Let background work answer, until `done` (or five seconds).
fn settle(h: &mut Harness<Yukimi>, done: impl Fn(&Yukimi) -> bool) {
    let start = Instant::now();
    while !done(h.program()) && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(5));
        h.send(Msg::NoteGone(0));
    }
    assert!(done(h.program()), "it settled");
}

fn has(h: &Harness<Yukimi>, w: WindowKey, text: &str) -> bool {
    h.texts(w).iter().any(|t| t == text)
}

fn active_aliases(selected: u32, active: &[u32], expected: Option<u32>) {
    let mut model = aizome_yukimi::fixture::model();
    model.generations.truncate(3);
    let target = model.generations[0].target.clone();
    for (i, generation) in model.generations.iter_mut().enumerate() {
        generation.number = i as u32 + 1;
        generation.link = format!("/nix/var/nix/profiles/system-{}-link", generation.number).into();
        if matches!(generation.number, 1 | 3) {
            generation.target = target.clone();
        }
        generation.current = generation.number == selected;
        generation.active = active.contains(&generation.number);
    }
    let app = Yukimi::with(
        Source::Sample(Arc::new(model)),
        Runner::Mock(Arc::new(|_| panic!("reading generation labels must not change the system"))),
        Clock::Fixed(aizome_yukimi::fixture::NOW, 21),
    );
    let mut h = Harness::new(app);
    let w = h.window();
    // Optional comparison evidence includes the real native window, before
    // asserting, so the original failure's rendered labels are preserved.
    if let Some(dir) = std::env::var_os("YUKIMI_ALIAS_PICTURES") {
        let file = format!("selected-{selected}-active-{active:?}.png");
        h.save_png(w, std::path::PathBuf::from(dir).join(file), 1.0);
    }
    let words = h.texts(w);
    match expected {
        Some(number) => {
            assert!(words.iter().any(|s| s.starts_with(&format!("generation {number} · Linux"))), "footer: {words:?}");
            assert!(words.iter().any(|s| s.contains(&format!("generation {number}, built"))), "overview: {words:?}");
        }
        None => assert!(!words.iter().any(|s| s.starts_with("generation ") || s.contains(", built ")), "{words:?}"),
    }
    assert_eq!(h.program().model.current_generation().map(|g| g.number), expected);
}

#[test]
fn active_generation_alias_prefers_the_selected_build() {
    // Installing then removing a package can make generation3 identical
    // to generation1, with the profile selecting3 and both marked active.
    active_aliases(3, &[1, 3], Some(3));
}

#[test]
fn active_generation_alias_can_be_an_older_selected_build() {
    active_aliases(1, &[1, 3], Some(1));
}

#[test]
fn active_generation_alias_uses_newest_running_when_selection_is_not_active() {
    // A different system is only selected for the next boot.
    active_aliases(2, &[1, 3], Some(3));
}

#[test]
fn active_generation_alias_does_not_call_a_prepared_build_running() {
    active_aliases(3, &[], None);
}

#[test]
fn completion_advice_only_offers_the_applicable_power_action() {
    use yukimi_system::completion::{Action, Completion};
    for action in [Action::None, Action::Reload, Action::Logout, Action::Reboot, Action::Unknown] {
        let mut model = aizome_yukimi::fixture::model();
        let completion = Completion::new(action.clone(), "The desktop's checked status.");
        model.completion = completion.clone();
        let app = Yukimi::with(
            Source::Sample(Arc::new(model)),
            Runner::Mock(Arc::new(|_| panic!("rendering advice must not perform an operation"))),
            Clock::Fixed(aizome_yukimi::fixture::NOW, 21),
        );
        let mut h = Harness::new(app);
        let w = h.window();
        h.send(Msg::Show(Page::Updates));
        assert!(has(&h, w, completion.title()), "{action:?}");
        assert!(has(&h, w, &completion.description()), "{action:?}");
        assert_eq!(has(&h, w, "Restart Now"), action == Action::Reboot);
        assert_eq!(has(&h, w, "Sign Out"), action == Action::Logout);
    }
}

#[test]
fn the_sidebar_goes_to_each_page() {
    let (mut h, w, _) = sample(WORKS);
    assert_eq!(h.program().page, Page::Overview);
    assert!(has(&h, w, "ganymede"));
    for (title, page) in [
        ("Installed", Page::Installed),
        ("Discover", Page::Discover),
        ("Updates", Page::Updates),
        ("History", Page::History),
        ("Storage", Page::Storage),
        ("Overview", Page::Overview),
    ] {
        let at =
            h.semantics(w).into_iter().find(|(s, _)| s.label.as_deref() == Some(title)).map(|(_, r)| r).expect(title);
        h.click(w, at.center());
        assert_eq!(h.program().page, page, "{title}");
    }
    // The menu's shortcuts go there too.
    h.command(w, '4');
    assert_eq!(h.program().page, Page::Updates);
}

#[test]
fn searching_finds_packages_and_opens_one() {
    let (mut h, w, _) = sample(WORKS);
    h.send(Msg::Show(Page::Discover));
    // The search field takes the keyboard when Discover opens.
    h.type_text(w, "image");
    assert_eq!(h.program().query, "image");
    settle(&mut h, |a| a.found.as_ref().is_some_and(|f| f.query == "image"));
    assert!(has(&h, w, "imagemagick"));
    assert!(has(&h, w, "broken"));
    // A newer query's answer is the one shown.
    h.send(Msg::Search("gimp".into()));
    settle(&mut h, |a| a.found.as_ref().is_some_and(|f| f.query == "gimp"));
    assert!(has(&h, w, "gimp2"));
    // The catalog's application by that name comes first.
    assert!(has(&h, w, "GIMP"));
    assert!(h.click_text(w, "gimp2"));
    let details = h.program().details.as_ref().map(|(k, _)| *k).expect("the details sheet");
    assert!(has(&h, details, "GNU Image Manipulation Program, the 2.10 series"));
    assert!(has(&h, details, "Install for Everyone"));
}

#[test]
fn implicit_catalog_apps_are_installed_but_are_not_written_when_adding_another_app() {
    let mut model = aizome_yukimi::fixture::model();
    model.store = None;
    model.catalog = yukimi_system::catalog::parse(
        r#"[{"id":"fish","name":"fish","description":"The desktop's shell.","category":"Terminals","packages":["fish"]},
            {"id":"kitty","name":"Kitty","description":"A terminal.","category":"Terminals","packages":["kitty"]}]"#,
    )
    .unwrap();
    for app in &mut model.catalog {
        app.setting = Some("calamares.applications".into());
    }
    model.configured.settings.insert("calamares.applications".into(), vec!["firefox".into()]);
    model.installer_applications = ["firefox".into(), "fish".into()].into();
    let model = Arc::new(model);
    let ran = Arc::new(Mutex::new(Vec::new()));
    let seen = ran.clone();
    let runner = Runner::Mock(Arc::new(move |op: &Operation| {
        seen.lock().unwrap().push(op.clone());
        vec![script(WORKS)]
    }));
    let mut app = Yukimi::with(Source::Sample(model), runner, Clock::Fixed(aizome_yukimi::fixture::NOW, 21));
    app.index = Some(Arc::new(aizome_yukimi::fixture::index()));
    let mut h = Harness::new(app);
    let w = h.window();
    h.send(Msg::Show(Page::Discover));
    assert!(has(&h, w, "fish"));
    assert!(h.semantics(w).iter().any(|(s, _)| s.label.as_deref() == Some("Installed") && s.disabled));
    // Only Kitty can be installed; fish already has a disabled Installed button.
    assert_eq!(h.semantics(w).iter().filter(|(s, _)| s.label.as_deref() == Some("Install")).count(), 1);
    assert!(h.click_text(w, "Install"));
    assert!(has(&h, w, "Install Kitty?"));
    assert!(ran.lock().unwrap().is_empty());
    assert!(click_last(&mut h, w, "Install"));
    settle(&mut h, |a| a.job.as_ref().is_some_and(|j| j.outcome.is_some()));
    assert_eq!(
        ran.lock().unwrap().as_slice(),
        &[Operation::ChangeSystem {
            change: SystemChange {
                applications: Some(("calamares.applications".into(), vec!["firefox".into(), "kitty".into()])),
                ..SystemChange::default()
            },
            what: "Kitty".into(),
            adding: true,
        }]
    );
}

#[test]
fn unavailable_catalog_apps_cannot_start_an_install() {
    let mut model = aizome_yukimi::fixture::model();
    model.catalog = yukimi_system::catalog::parse(
        r#"[{"id":"discord","name":"Discord","description":"Chat.","category":"Communication",
             "packages":["discord"],"unavailable":"Not available for aarch64-linux."}]"#,
    )
    .unwrap();
    let runner = Runner::Mock(Arc::new(|_| panic!("an unavailable app must not run an operation")));
    let app = Yukimi::with(Source::Sample(Arc::new(model)), runner, Clock::Fixed(aizome_yukimi::fixture::NOW, 21));
    let mut h = Harness::new(app);
    let w = h.window();
    h.send(Msg::Show(Page::Discover));
    assert!(has(&h, w, "Discord"));
    assert!(has(&h, w, "Not available for aarch64-linux."));
    assert!(h.semantics(w).iter().any(|(s, _)| s.label.as_deref() == Some("Unavailable") && s.disabled));
    h.send(Msg::InstallApp("discord".into()));
    assert!(!has(&h, w, "Install Discord?"));
    assert!(h.program().job.is_none());
}

#[test]
fn package_details_respect_an_unavailable_catalog_program() {
    let mut model = aizome_yukimi::fixture::model();
    model.configured.yukimi.programs.clear();
    model.store = None;
    model.catalog = yukimi_system::catalog::parse(
        r#"[{"id":"steam","name":"Steam","description":"Games.","category":"Games",
             "program":"steam","unavailable":"A dependency is unavailable on ARM."}]"#,
    )
    .unwrap();
    let runner = Runner::Mock(Arc::new(|_| panic!("an unavailable app must not run an operation")));
    let app = Yukimi::with(Source::Sample(Arc::new(model)), runner, Clock::Fixed(aizome_yukimi::fixture::NOW, 21));
    let mut h = Harness::new(app);
    h.send(Msg::Open(aizome_yukimi::fixture::index().get("steam").unwrap().clone()));
    let sheet = h.program().details.as_ref().unwrap().0;
    assert!(h.semantics(sheet).iter().any(|(s, _)| s.label.as_deref() == Some("Install for Everyone") && s.disabled));
}

#[test]
fn install_for_everyone_asks_first_then_runs_the_helper() {
    let (mut h, w, ran) = sample(WORKS);
    h.send(Msg::Show(Page::Discover));
    let gimp2 = aizome_yukimi::fixture::index().get("gimp2").cloned().unwrap();
    h.send(Msg::Open(gimp2));
    let details = h.program().details.as_ref().map(|(k, _)| *k).unwrap();
    assert!(h.click_text(details, "Install for Everyone"));
    // Nothing runs before the question is answered.
    assert!(ran.lock().unwrap().is_empty());
    assert!(has(&h, w, "Install gimp2 for everyone?"), "{:?}", h.texts(w));
    assert!(click_last(&mut h, w, "Install"));
    let expected = Operation::ChangeSystem {
        change: SystemChange {
            packages: Some(vec!["gimp".into(), "inkscape".into(), "ripgrep".into(), "gimp2".into()]),
            ..SystemChange::default()
        },
        what: "gimp2".into(),
        adding: true,
    };
    assert_eq!(ran.lock().unwrap().as_slice(), std::slice::from_ref(&expected));
    // What the helper is asked, as the GTK Yukimi asks it.
    assert_eq!(expected.helper_args(None), ["change", "--packages", "gimp,inkscape,ripgrep,gimp2", "--mode", "auto"]);
    settle(&mut h, |a| a.job.as_ref().is_some_and(|j| j.outcome.is_some()));
    let job = h.program().job.as_ref().unwrap();
    assert_eq!(job.outcome, Some(Outcome::Done("gimp2 is installed for everyone".into())));
    assert!(job.log.iter().any(|l| l.contains("gimp2-2.10.38.drv")));
    // The sheet says so a moment, then goes; the note stays in the status line.
    let sheet = h.program().job_sheet.unwrap();
    assert!(has(&h, sheet, "gimp2 is installed for everyone"));
    h.advance(Duration::from_secs(1));
    assert!(h.program().job.is_none());
    assert!(has(&h, w, "gimp2 is installed for everyone"));
}

#[test]
fn install_for_me_and_try_it_need_no_password() {
    let (mut h, _, ran) = sample(WORKS);
    let htop = aizome_yukimi::fixture::index().get("htop").cloned().unwrap();
    h.send(Msg::InstallForMe(htop.clone()));
    assert_eq!(ran.lock().unwrap().as_slice(), [Operation::InstallForMe { attr: "htop".into(), unfree: false }]);
    assert!(!ran.lock().unwrap()[0].is_system());
    settle(&mut h, |a| a.job.as_ref().is_some_and(|j| j.outcome.is_some()));
    h.advance(Duration::from_secs(1));
    // Trying runs nothing of Yukimi's: a terminal opens with nix shell.
    h.send(Msg::TryIt(htop));
    assert_eq!(ran.lock().unwrap().len(), 1);
    assert!(h.program().notes.iter().any(|(_, n)| n == "Trying htop in a terminal"));
}

#[test]
fn a_failure_stays_with_its_log() {
    let (mut h, _, _) = sample(FAILS);
    h.send(Msg::Run(Operation::Rollback { generation: 26 }));
    settle(&mut h, |a| a.job.as_ref().is_some_and(|j| j.outcome.is_some()));
    let sheet = h.program().job_sheet.unwrap();
    let job = h.program().job.as_ref().unwrap();
    let Some(Outcome::Failed(why)) = &job.outcome else { panic!("{:?}", job.outcome) };
    assert!(why.starts_with("error: builder for gimp2 failed"), "{why}");
    assert!(!why.contains("was put back"));
    assert!(!why.contains("system was not changed"));
    assert!(job.details, "the log shows");
    assert!(has(&h, sheet, "building the new system"));
    // It stays until closed.
    h.advance(Duration::from_secs(5));
    assert!(h.program().job.is_some());
    assert!(h.click_text(sheet, "Close"), "{:?}", h.texts(sheet));
    assert!(h.program().job.is_none());
}

#[test]
fn stopping_stops() {
    let (mut h, _, _) = sample("sleep 30");
    let started = Instant::now();
    h.send(Msg::Run(Operation::Clean { older_than_days: Some(30) }));
    std::thread::sleep(Duration::from_millis(100));
    h.send(Msg::StopJob);
    settle(&mut h, |a| a.job.as_ref().is_some_and(|j| j.outcome.is_some()));
    assert!(started.elapsed() < Duration::from_secs(10));
    let Some(Outcome::Failed(why)) = &h.program().job.as_ref().unwrap().outcome else { panic!() };
    assert!(why.starts_with("Stopped."), "{why}");
}

#[test]
fn removing_takes_just_that_entry_out() {
    let (mut h, w, ran) = sample(WORKS);
    h.send(Msg::Show(Page::Installed));
    assert!(has(&h, w, "ADDED WITH YUKIMI"));
    h.send(Msg::Remove(aizome_yukimi::app::Removal::Package("ripgrep".into())));
    assert!(has(&h, w, "Remove ripgrep?"));
    assert!(click_last(&mut h, w, "Remove"));
    assert_eq!(
        ran.lock().unwrap().as_slice(),
        [Operation::ChangeSystem {
            change: SystemChange { packages: Some(vec!["gimp".into(), "inkscape".into()]), ..SystemChange::default() },
            what: "ripgrep".into(),
            adding: false,
        }]
    );
    settle(&mut h, |a| a.job.as_ref().is_some_and(|j| j.outcome.is_some()));
    h.advance(Duration::from_secs(1));
    // An entry written in configuration.nix comes out of its list.
    h.send(Msg::Remove(aizome_yukimi::app::Removal::Listed { attr: "wget".into(), user: None }));
    assert!(click_last(&mut h, w, "Remove"));
    let last = ran.lock().unwrap().last().cloned().unwrap();
    assert_eq!(last.helper_args(None), ["change", "--unlist-system", "wget", "--mode", "auto"]);
}

#[test]
fn updating_takes_what_moves_forward() {
    let (mut h, w, ran) = sample(WORKS);
    h.send(Msg::Show(Page::Updates));
    assert!(has(&h, w, "newer version"));
    assert!(has(&h, w, "couldn't check"));
    assert!(has(&h, w, "Changes"));
    assert!(has(&h, w, "Pinned commit"));
    assert!(h.texts(w).iter().any(|t| t.contains("Pinned:") && t.contains("Target:")));
    // On a Sekka system one update takes Sekka and every newer source.
    assert!(h.click_text(w, "Update"));
    let op = ran.lock().unwrap().first().cloned().unwrap();
    assert_eq!(
        op,
        Operation::CheckUpdate {
            operation: Box::new(Operation::UpdateSekka { inputs: vec!["nixpkgs".into(), "sekka".into()] })
        }
    );
    assert_eq!(op.helper_args(None), ["preflight", "--sekka", "--mode", "auto", "--update", "nixpkgs,sekka"]);
    settle(&mut h, |a| a.job.as_ref().is_some_and(|j| j.outcome.is_some()));
    let operations = ran.lock().unwrap();
    assert_eq!(operations.len(), 2);
    let args = operations[1].helper_args(None);
    assert!(args.windows(2).any(|a| a == ["--lock", "/nix/store/checked.lock"]));
    assert!(args.windows(2).any(|a| a == ["--checked-source", "/nix/store/checked-source"]));
}

const NEEDS_BUILD: &str = r#"echo '{"source":"/nix/store/checked-source","lock":"/nix/store/checked.lock","builds":["cargo-geiger-0.13.0"]}'"#;

#[test]
fn an_uncached_package_is_named_and_can_be_cancelled_before_the_update() {
    let (mut h, w, ran) = sample_with_check(WORKS, NEEDS_BUILD);
    h.send(Msg::Show(Page::Updates));
    assert!(h.click_text(w, "Update"));
    settle(&mut h, |a| a.job.is_none());
    assert!(has(&h, w, "Some packages need to be built"));
    assert!(h.texts(w).iter().any(|s| s.contains("cargo-geiger-0.13.0")));
    assert_eq!(ran.lock().unwrap().len(), 1);
    if let Some(dir) = std::env::var_os("YUKIMI_PREFLIGHT_PICTURES") {
        h.save_png(w, std::path::PathBuf::from(dir).join("uncached-package.png"), 1.0);
    }
    assert!(click_last(&mut h, w, "Cancel"));
    h.advance(Duration::from_secs(1));
    assert_eq!(ran.lock().unwrap().len(), 1);
    assert!(h.program().job.is_none());
}

#[test]
fn agreeing_to_build_applies_the_exact_checked_update() {
    let (mut h, w, ran) = sample_with_check(WORKS, NEEDS_BUILD);
    h.send(Msg::Run(Operation::UpdateFlake { inputs: vec!["nixpkgs".into()] }));
    settle(&mut h, |a| a.job.is_none());
    assert_eq!(ran.lock().unwrap().len(), 1);
    assert!(click_last(&mut h, w, "Build and Update"));
    settle(&mut h, |a| a.job.as_ref().is_some_and(|j| j.outcome.is_some()));
    let operations = ran.lock().unwrap();
    assert_eq!(operations.len(), 2);
    let Operation::CheckedUpdate { operation, report } = &operations[1] else { panic!("unchecked update") };
    assert_eq!(**operation, Operation::UpdateFlake { inputs: vec!["nixpkgs".into()] });
    assert_eq!(report.lock.to_str(), Some("/nix/store/checked.lock"));
    assert_eq!(report.source, "/nix/store/checked-source");
}

#[test]
fn failed_or_unreadable_checks_never_start_an_update() {
    for check in [FAILS, "echo unreadable"] {
        let (mut h, _, ran) = sample_with_check(WORKS, check);
        h.send(Msg::Run(Operation::UpdateSekka { inputs: vec![] }));
        settle(&mut h, |a| a.job.as_ref().is_some_and(|j| j.outcome.is_some()));
        assert!(matches!(h.program().job.as_ref().unwrap().outcome, Some(Outcome::Failed(_))));
        assert_eq!(ran.lock().unwrap().len(), 1);
    }
}

#[test]
fn cancellation_wins_over_a_check_result_already_in_flight() {
    let (mut h, _, ran) = sample_with_check(WORKS, "sleep 10");
    h.send(Msg::Run(Operation::UpdateSekka { inputs: vec![] }));
    let id = h.program().job.as_ref().unwrap().id;
    h.send(Msg::StopJob);
    h.send(Msg::Job(
        id,
        aizome_yukimi::job::JobEvent::Done(Ok(
            r#"{"source":"/nix/store/checked-source","lock":"/nix/store/checked.lock","builds":[]}"#.into(),
        )),
    ));
    assert_eq!(ran.lock().unwrap().len(), 1);
    assert!(matches!(h.program().job.as_ref().unwrap().outcome, Some(Outcome::Failed(_))));
}

#[test]
fn going_back_and_cleaning_up_ask_first() {
    let (mut h, w, ran) = sample(WORKS);
    h.send(Msg::Show(Page::History));
    h.send(Msg::ToggleGeneration(27));
    settle(&mut h, |a| matches!(a.changes.get(&27), Some(Changes::Ready { .. })));
    // What 27 changed from 26: it has its packages, and can be returned to.
    assert!(has(&h, w, "Return…"));
    assert!(h.click_text(w, "Return…"));
    assert!(has(&h, w, "Return to generation 27?"));
    assert!(click_last(&mut h, w, "Return"));
    assert_eq!(ran.lock().unwrap().as_slice(), [Operation::Rollback { generation: 27 }]);
    settle(&mut h, |a| a.job.as_ref().is_some_and(|j| j.outcome.is_some()));
    h.advance(Duration::from_secs(1));

    h.send(Msg::Show(Page::Storage));
    h.send(Msg::Older(2));
    h.send(Msg::CleanUp);
    assert!(has(&h, w, "Clean up the store?"));
    assert!(click_last(&mut h, w, "Clean up"));
    assert_eq!(ran.lock().unwrap().last(), Some(&Operation::Clean { older_than_days: Some(90) }));
}

/// A keyboard-only person's Return on Clean Up…, held: it asks, and its
/// repeats don't answer the alert's default button for them. Let go and
/// pressed again, Return answers.
#[test]
fn a_return_held_on_clean_up_asks_and_cleans_nothing() {
    let (mut h, w, ran) = sample(WORKS);
    h.send(Msg::Show(Page::Storage));
    h.send(Msg::Older(2));
    // Tab to Clean Up…, which the focus scrolls into view.
    let on_it = |h: &Harness<Yukimi>| match (h.focused_rect(w), h.find(w, "Clean Up…")) {
        (Some(focus), Some(button)) => button.contains(focus.center()),
        _ => false,
    };
    for _ in 0..80 {
        if on_it(&h) {
            break;
        }
        h.named(w, NamedKey::Tab, Modifiers::NONE);
    }
    assert!(on_it(&h), "Tab reaches Clean Up…");
    let enter = Key::Named(NamedKey::Enter);
    h.key_down(w, enter.clone(), Modifiers::NONE);
    assert!(has(&h, w, "Clean up the store?"), "Return on the button asks");
    for _ in 0..40 {
        h.key_repeat(w, enter.clone(), Modifiers::NONE);
    }
    let cleaned = ran.lock().unwrap().clone();
    assert!(cleaned.is_empty(), "the held Return answered the alert: {cleaned:?}");
    assert!(has(&h, w, "Clean up the store?"), "the alert still asks");
    h.key_up(w, enter, Modifiers::NONE);
    h.named(w, NamedKey::Enter, Modifiers::NONE);
    assert_eq!(ran.lock().unwrap().as_slice(), [Operation::Clean { older_than_days: Some(90) }]);
}

#[test]
fn deleting_a_generation_says_what_comes_back_and_asks_first() {
    let (mut h, w, ran) = sample(WORKS);
    h.send(Msg::Show(Page::History));
    // Beside each older generation, what deleting it gives back on disk,
    // not everything it needs.
    assert!(has(&h, w, "96 MB") && has(&h, w, "2.6 GB"));
    assert!(!has(&h, w, "18 GB"));
    h.send(Msg::ToggleGeneration(26));
    settle(&mut h, |a| matches!(a.changes.get(&26), Some(Changes::Ready { .. })));
    assert!(h.texts(w).iter().any(|t| t.contains("about 96 MB on disk, comes back once garbage is collected")));
    assert!(h.click_text(w, "Delete…"));
    assert!(has(&h, w, "Delete generation 26?"));
    assert!(h.texts(w).iter().any(|t| t.contains("frees about 96 MB") && t.contains("13 GB that nothing needs")));
    // Delete alone leaves the garbage for the next clean-up.
    assert!(click_last(&mut h, w, "Delete"));
    assert_eq!(ran.lock().unwrap().as_slice(), [Operation::Delete { generations: vec![26], collect: false }]);
    settle(&mut h, |a| a.job.as_ref().is_some_and(|j| j.outcome.is_some()));
    h.advance(Duration::from_secs(1));
    h.send(Msg::Delete(25));
    assert!(click_last(&mut h, w, "Delete and Clean Up"));
    assert_eq!(ran.lock().unwrap().last(), Some(&Operation::Delete { generations: vec![25], collect: true }));
}

#[test]
fn the_generations_in_use_cant_be_deleted() {
    let (mut h, w, ran) = sample(WORKS);
    h.send(Msg::Show(Page::History));
    h.send(Msg::ToggleGeneration(28));
    settle(&mut h, |a| matches!(a.changes.get(&28), Some(Changes::Ready { .. })));
    assert!(!has(&h, w, "Delete…"));
    // Asked anyway (from a stale view), it says so and runs nothing.
    h.send(Msg::Delete(28));
    assert!(!has(&h, w, "Delete generation 28?"));
    assert!(h.program().notes.iter().any(|(_, n)| n.contains("in use")));
    assert!(ran.lock().unwrap().is_empty());
}

#[test]
fn generations_selected_together_are_priced_and_deleted_together() {
    let (mut h, w, ran) = sample(WORKS);
    h.send(Msg::Show(Page::History));
    let tick = |h: &Harness<Yukimi>, n: u32| h.find_id(w, &format!("tick-{n}")).expect("a box").center();
    // The running generation can't be selected, or deleted from a stale
    // selection.
    assert!(h.find_id(w, "tick-28").is_none());
    h.send(Msg::Tick { number: 28, on: true, run: false });
    assert!(h.program().ticked.numbers.is_empty());
    // Selecting one doesn't open it.
    h.click(w, tick(&h, 24));
    assert!(!h.program().opened.contains(&24));
    assert!(has(&h, w, "1 selected · frees about 1.9 GB"), "{:?}", h.texts(w));
    // Shift-click: every one from the last clicked.
    h.click_with(w, tick(&h, 26), Modifiers::SHIFT);
    assert_eq!(h.program().ticked.numbers.iter().copied().collect::<Vec<_>>(), [24, 25, 26]);
    // Nothing only 24 to 26 have: what each frees alone, added up.
    settle(&mut h, |a| a.ticked.priced().is_some());
    assert!(has(&h, w, "3 selected · frees about 2.4 GB"), "{:?}", h.texts(w));
    // With 27, what all four kept goes too: more than one at a time frees.
    assert!(h.click_text(w, "Select All"));
    settle(&mut h, |a| a.ticked.priced().is_some());
    assert!(has(&h, w, "4 selected · frees about 6.9 GB"), "{:?}", h.texts(w));
    assert!(!has(&h, w, "Select All"));
    assert!(h.click_text(w, "Delete…"));
    assert!(has(&h, w, "Delete generations 24–27?"), "{:?}", h.texts(w));
    assert!(h.texts(w).iter().any(|t| t.contains("Deleting them frees about 6.9 GB")
        && t.contains("nothing older to go back to")
        && t.contains("13 GB that nothing needs")));
    assert!(click_last(&mut h, w, "Delete and Clean Up"));
    assert_eq!(
        ran.lock().unwrap().as_slice(),
        [Operation::Delete { generations: vec![24, 25, 26, 27], collect: true }]
    );
    settle(&mut h, |a| a.job.as_ref().is_some_and(|j| j.outcome.is_some()));
}

#[test]
fn unselecting_runs_and_selecting_none() {
    let (mut h, w, _) = sample(WORKS);
    h.send(Msg::Show(Page::History));
    h.send(Msg::TickAll(true));
    // Shift-unticking from 27 to 25 leaves 24.
    h.send(Msg::Tick { number: 27, on: false, run: false });
    h.send(Msg::Tick { number: 25, on: false, run: true });
    assert_eq!(h.program().ticked.numbers.iter().copied().collect::<Vec<_>>(), [24]);
    assert!(has(&h, w, "1 selected · frees about 1.9 GB"));
    // Only some are selected, so there's one prompt for those, without
    // the warning about what's left.
    h.send(Msg::DeleteTicked);
    assert!(has(&h, w, "Delete generation 24?"));
    assert!(!h.texts(w).iter().any(|t| t.contains("nothing older")));
    assert!(click_last(&mut h, w, "Cancel"));
    assert!(h.click_text(w, "Select None"));
    assert!(h.program().ticked.numbers.is_empty());
    assert!(has(&h, w, "5 generations") && !has(&h, w, "Delete…"));
}

#[test]
fn the_heaviest_can_be_grouped_by_app() {
    let (mut h, w, _) = sample(WORKS);
    h.send(Msg::Show(Page::Storage));
    let group = h.find_id(w, "group-by-app").expect("the box").center();
    h.click(w, group);
    assert!(h.program().by_app);
    assert!(has(&h, w, "ghc") && has(&h, w, "9.10.3"));
    h.click(w, group);
    assert!(!h.program().by_app);
}

#[test]
fn cleaning_up_says_what_comes_back() {
    let (mut h, w, _) = sample(WORKS);
    h.send(Msg::Show(Page::Storage));
    h.send(Msg::Older(0));
    assert!(h.texts(w).iter().any(|t| t.contains("Frees about 15 GB on disk") && t.contains("generation 24")));
    h.send(Msg::Older(1));
    assert!(h.texts(w).iter().any(|t| t.contains("No generation is old enough")));
    h.send(Msg::CleanUp);
    assert!(h.texts(w).iter().any(|t| t.contains("none is old enough") && t.contains("About 13 GB comes back")));
}

#[test]
fn the_running_generation_shows_what_it_changed() {
    let (mut h, w, _) = sample(WORKS);
    h.send(Msg::Show(Page::History));
    h.send(Msg::ToggleGeneration(28));
    settle(&mut h, |a| matches!(a.changes.get(&28), Some(Changes::Ready { .. })));
    for name in ["firefox", "linux", "nodejs", "gimp", "vlc"] {
        assert!(has(&h, w, name), "{name}");
    }
    assert!(has(&h, w, "24.9.0 → 22.20.0"));
    // The running one can't be returned to: it's where the system is.
    assert!(!has(&h, w, "Return…"));
    h.send(Msg::ToggleGeneration(28));
    assert!(!has(&h, w, "vlc"));
}

#[test]
fn pages_scroll() {
    let (mut h, w, _) = sample(WORKS);
    h.send(Msg::Show(Page::Installed));
    let before = h.find(w, "ADDED WITH YUKIMI").expect("the first group");
    h.scroll(w, Point::new(600.0, 400.0), Vec2::new(0.0, 300.0));
    let after = h.find(w, "ADDED WITH YUKIMI");
    assert!(after.is_none_or(|r| r.y0 < before.y0 - 200.0), "{before:?} {after:?}");
    // Each page keeps its own place.
    h.send(Msg::Show(Page::Storage));
    assert!(h.find(w, "The Nix store").is_some_and(|r| r.y0 < 120.0));
}

#[test]
fn nothing_is_changed_when_looking_at_another_system() {
    let ran = Arc::new(Mutex::new(Vec::new()));
    let seen = ran.clone();
    let dir = std::env::temp_dir().join(format!("aizome-yukimi-elsewhere-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("nixos")).unwrap();
    std::fs::write(
        dir.join("nixos/configuration.nix"),
        "{ pkgs, ... }: { environment.systemPackages = [ pkgs.git ]; }\n",
    )
    .unwrap();
    let paths = aizome_yukimi::paths::Paths { etc: dir.clone(), elsewhere: true };
    let runner = Runner::Mock(Arc::new(move |op: &Operation| {
        seen.lock().unwrap().push(op.clone());
        Vec::new()
    }));
    let mut h = Harness::new(Yukimi::with(Source::System(paths), runner, Clock::System));
    settle(&mut h, |a| !a.loading);
    assert_eq!(h.program().model.configured.system.len(), 1);
    h.send(Msg::Run(Operation::InstallForMe { attr: "htop".into(), unfree: false }));
    h.send(Msg::InstallForEveryone("htop".into()));
    assert!(ran.lock().unwrap().is_empty());
    assert!(h.program().job.is_none());
    assert!(h.program().notes.iter().any(|(_, n)| n.contains("changes nothing")));
    let _ = std::fs::remove_dir_all(dir);
}

/// Click the last button called `label`: an alert's, over a page that
/// has one of the same name.
fn click_last(h: &mut Harness<Yukimi>, w: WindowKey, label: &str) -> bool {
    let found =
        h.semantics(w).into_iter().filter(|(s, _)| s.label.as_deref() == Some(label)).map(|(_, r)| r).next_back();
    match found {
        Some(r) => {
            h.click(w, r.center());
            true
        }
        None => false,
    }
}

#[test]
fn the_rest_of_the_system_shows_all_and_filters() {
    let (mut h, w, _) = sample(WORKS);
    h.send(Msg::Show(Page::Installed));
    // 40 more than the groups above show: the first 25, then "Show all".
    assert!(has(&h, w, "Show all 40"), "{:?}", h.texts(w));
    // It's further down: scroll to it.
    h.scroll(w, Point::new(600.0, 400.0), Vec2::new(0.0, 4000.0));
    assert!(h.click_text(w, "Show all 40"));
    assert!(h.program().show_all);
    assert!(!has(&h, w, "Show all 40"));
    assert!(has(&h, w, "aizome"));
    // Filtering starts from the first rows again, and says when nothing matches.
    h.send(Msg::Filter("mes".into()));
    assert!(!h.program().show_all);
    assert!(has(&h, w, "mesa"));
    assert!(!has(&h, w, "aizome"));
    h.send(Msg::Filter("emacs".into()));
    assert!(has(&h, w, "Nothing called “emacs” is part of the system."));
}

fn pick(setting: &str, id: &str, on: bool) -> Msg {
    Msg::Pick { setting: setting.into(), id: id.into(), on }
}

#[test]
fn the_desktops_and_login_screen_are_chosen_then_applied_once() {
    let (mut h, w, ran) = sample(WORKS);
    assert!(h.click_text(w, "Desktops"), "the sidebar offers Desktops");
    assert_eq!(h.program().page, Page::Desktops);
    for text in ["Desktops and login", "Default desktop", "Login screen", "Automatic", "Plasma Login"] {
        assert!(h.texts(w).iter().any(|t| t.eq_ignore_ascii_case(text)), "{text}: {:?}", h.texts(w));
    }
    // Picking changes nothing yet.
    h.send(pick("calamares.desktops", "gnome", false));
    h.send(pick("calamares.loginScreen", "aizome", true));
    assert!(ran.lock().unwrap().is_empty());
    assert!(has(&h, w, "not applied yet"));
    assert!(has(&h, w, "removing"));
    // Apply asks first, saying what changes.
    h.send(Msg::ApplyChoices);
    assert!(ran.lock().unwrap().is_empty());
    assert!(has(&h, w, "Apply these changes?"), "{:?}", h.texts(w));
    let body = h.texts(w).into_iter().find(|t| t.starts_with("Desktops: removing GNOME.")).expect("what changes");
    assert!(body.contains("Login screen: Aizome, instead of Automatic."), "{body}");
    assert!(click_last(&mut h, w, "Apply"));
    let expected = Operation::Choose {
        choices: vec![
            ("calamares.desktops".into(), vec!["aizome".into(), "tatami".into()]),
            ("calamares.loginScreen".into(), vec!["aizome".into()]),
        ],
        what: "the desktops and the login screen".into(),
    };
    assert_eq!(ran.lock().unwrap().as_slice(), std::slice::from_ref(&expected));
    assert_eq!(
        expected.helper_args(None),
        [
            "change",
            "--choose",
            "calamares.desktops=aizome,tatami",
            "--choose",
            "calamares.loginScreen=aizome",
            "--mode",
            "auto"
        ]
    );
    settle(&mut h, |a| a.job.as_ref().is_some_and(|j| j.outcome.is_some()));
    assert_eq!(
        h.program().job.as_ref().unwrap().outcome,
        Some(Outcome::Done("The desktops and the login screen changed".into()))
    );
}

#[test]
fn a_default_desktop_stays_among_the_desktops() {
    let (mut h, _, _) = sample(WORKS);
    h.send(Msg::Show(Page::Desktops));
    // Taking out the default desktop moves the default to one that's left.
    h.send(pick("calamares.desktops", "aizome", false));
    assert_eq!(h.program().chosen("calamares.defaultDesktop"), ["tatami"]);
    assert!(h.program().choice_problems().is_empty(), "{:?}", h.program().choice_problems());
    // Putting it back puts the default back.
    h.send(pick("calamares.desktops", "aizome", true));
    assert_eq!(h.program().chosen("calamares.defaultDesktop"), ["aizome"]);
    assert!(h.program().choice_changes().is_empty(), "{:?}", h.program().choice_changes());
    // One chosen on purpose stays.
    h.send(pick("calamares.defaultDesktop", "gnome", true));
    h.send(pick("calamares.desktops", "aizome", false));
    h.send(pick("calamares.desktops", "aizome", true));
    assert_eq!(h.program().chosen("calamares.defaultDesktop"), ["gnome"]);
    // A value that isn't offered isn't taken.
    h.send(pick("calamares.defaultDesktop", "windows", true));
    assert_eq!(h.program().chosen("calamares.defaultDesktop"), ["gnome"]);
    h.send(Msg::RevertChoices);
    assert!(h.program().choice_changes().is_empty());
}

#[test]
fn what_an_option_needs_must_be_chosen_before_applying() {
    let (mut h, w, ran) = sample(WORKS);
    h.send(Msg::Show(Page::Desktops));
    h.send(pick("calamares.loginScreen", "aizome", true));
    h.send(pick("calamares.desktops", "aizome", false));
    let problems = h.program().choice_problems();
    assert_eq!(problems, ["Aizome as the login screen needs Aizome among the desktops"], "{problems:?}");
    assert!(has(&h, w, "Aizome as the login screen needs Aizome among the desktops."));
    h.send(Msg::ApplyChoices);
    assert!(!has(&h, w, "Apply these changes?"));
    assert!(ran.lock().unwrap().is_empty());
    // Every desktop out is a problem too.
    h.send(Msg::RevertChoices);
    for id in ["aizome", "tatami", "gnome"] {
        h.send(pick("calamares.desktops", id, false));
    }
    assert_eq!(h.program().choice_problems(), ["Choose at least one of the desktops"]);
}

#[test]
fn early_updates_ask_then_follow_sekkas_main() {
    let (mut h, w, ran) = sample(WORKS);
    h.send(Msg::Show(Page::Updates));
    assert!(has(&h, w, "Early updates"));
    h.send(Msg::Early(true));
    assert!(has(&h, w, "Turn on early updates?"), "{:?}", h.texts(w));
    assert!(h.texts(w).iter().any(|t| t.contains("from nightly to main")));
    assert!(ran.lock().unwrap().is_empty());
    assert!(click_last(&mut h, w, "Turn On"));
    assert_eq!(
        ran.lock().unwrap().as_slice(),
        [Operation::CheckUpdate { operation: Box::new(Operation::Early { on: true }) }]
    );
    settle(&mut h, |a| a.job.as_ref().is_some_and(|j| j.outcome.is_some()));
    // Already following the nightly: nothing to ask.
    h.advance(Duration::from_secs(1));
    h.send(Msg::Early(false));
    assert!(h.program().notes.iter().any(|(_, n)| n == "Sekka updates from the nightly already"));
    assert_eq!(ran.lock().unwrap().len(), 2);
}

#[test]
fn sekka_on_another_branch_goes_back_to_the_nightly() {
    let mut model = aizome_yukimi::fixture::model();
    model.sekka_url = Some("git+https://github.com/bitemyapp/sekka?ref=feature%2Fx&shallow=1".into());
    let (mut h, w, ran) = sample_of(model, WORKS, CHECKED);
    h.send(Msg::Show(Page::Updates));
    // Neither the nightly nor early updates: the way back is offered.
    assert!(has(&h, w, "Sekka follows feature/x"), "{:?}", h.texts(w));
    assert!(!has(&h, w, "Early updates"));
    assert!(click_last(&mut h, w, "Back to Nightly"));
    assert!(has(&h, w, "Go back to nightly updates?"), "{:?}", h.texts(w));
    assert!(h.texts(w).iter().any(|t| t.contains("from feature/x to nightly")));
    assert!(click_last(&mut h, w, "Cancel"));
    assert!(has(&h, w, "Sekka follows feature/x"));
    assert!(click_last(&mut h, w, "Back to Nightly"));
    assert!(ran.lock().unwrap().is_empty());
    assert!(click_last(&mut h, w, "Go Back"));
    assert_eq!(
        ran.lock().unwrap().as_slice(),
        [Operation::CheckUpdate { operation: Box::new(Operation::Early { on: false }) }]
    );

    // A pinned commit too, and `yukimi --nightly` asks the same.
    let mut model = aizome_yukimi::fixture::model();
    model.sekka_url = Some("github:bitemyapp/sekka/2111c84ac0b4555518b9482ec436f813d26905ef".into());
    let (mut h, w, ran) = sample_of(model, WORKS, CHECKED);
    h.send(Msg::Launched(vec!["--nightly".into()]));
    assert_eq!(h.program().page, Page::Updates);
    assert!(has(&h, w, "Sekka is pinned to 2111c84"), "{:?}", h.texts(w));
    assert!(has(&h, w, "Go back to nightly updates?"), "{:?}", h.texts(w));
    assert!(h.texts(w).iter().any(|t| t.contains("from pinned commit 2111c84 to nightly")));
    assert!(ran.lock().unwrap().is_empty());
}

#[test]
fn early_updates_name_the_pin_they_replace() {
    let mut model = aizome_yukimi::fixture::model();
    model.sekka_url = Some("github:bitemyapp/sekka/2111c84ac0b4555518b9482ec436f813d26905ef".into());
    let (mut h, w, ran) = sample_of(model, WORKS, CHECKED);
    h.send(Msg::Launched(vec!["--early".into()]));
    assert!(h.texts(w).iter().any(|t| t.contains("from pinned commit 2111c84 to main")));
    assert!(click_last(&mut h, w, "Cancel"));
    assert!(ran.lock().unwrap().is_empty());
}

#[test]
fn early_updates_on_a_custom_main_source_keep_the_same_branch() {
    let mut model = aizome_yukimi::fixture::model();
    model.sekka_url = Some("github:bitemyapp/sekka/main?dir=sub".into());
    let (mut h, w, ran) = sample_of(model, WORKS, CHECKED);
    h.send(Msg::Launched(vec!["--early".into()]));
    assert!(!h.texts(w).iter().any(|t| t.contains("from main to main")), "{:?}", h.texts(w));
    assert!(h.texts(w).iter().any(|t| t.contains("keep following main")));
    assert!(click_last(&mut h, w, "Cancel"));
    assert!(ran.lock().unwrap().is_empty());
}

#[test]
fn a_locked_revision_does_not_pin_a_followed_branch() {
    let (mut h, w, ran) = sample(WORKS);
    h.send(Msg::Show(Page::Updates));
    h.send(Msg::ChooseBranch("sekka".into()));
    h.send(Msg::Branches(Ok(vec!["nightly".into()])));
    let sheet = h.program().branch.as_ref().unwrap().sheet;
    assert!(has(&h, sheet, "following"));
    h.send(Msg::Follow("nightly".into()));
    assert!(h.program().notes.iter().any(|(_, n)| n == "sekka already follows nightly"));
    assert!(!has(&h, w, "Follow nightly?"));
    assert!(ran.lock().unwrap().is_empty());
}

#[test]
fn a_git_pin_on_nightly_can_follow_nightly_again() {
    let mut model = aizome_yukimi::fixture::model();
    let rev = "2111c84ac0b4555518b9482ec436f813d26905ef";
    model.sekka_url = Some(format!("git+https://github.com/bitemyapp/sekka?ref=nightly&rev={rev}"));
    let input = model.inputs.iter_mut().find(|i| i.name == "sekka").unwrap();
    let original = yukimi_config::lock::Locked {
        kind: "git".into(),
        url: Some("https://github.com/bitemyapp/sekka".into()),
        reference: Some("nightly".into()),
        rev: Some(rev.into()),
        ..Default::default()
    };
    input.locked = Some(original.clone());
    input.original = Some(original);
    let (mut h, w, ran) = sample_of(model, WORKS, CHECKED);
    h.send(Msg::Show(Page::Updates));
    assert!(has(&h, w, "Sekka is pinned to 2111c84"));
    assert!(has(&h, w, "2111c84"), "the Sources row shows the pin");
    h.send(Msg::ChooseBranch("sekka".into()));
    h.send(Msg::Branches(Ok(vec!["nightly".into()])));
    let sheet = h.program().branch.as_ref().unwrap().sheet;
    assert!(h.texts(sheet).iter().any(|t| t.starts_with("sekka is pinned to 2111c84.")));
    assert!(!has(&h, sheet, "following"));
    h.send(Msg::Follow("nightly".into()));
    assert!(has(&h, w, "Follow nightly?"), "{:?}", h.program().notes);
    assert!(h.texts(w).iter().any(|t| t.contains("from pinned commit 2111c84 to nightly")));
    assert!(click_last(&mut h, w, "Cancel"));
    assert!(ran.lock().unwrap().is_empty());
}

#[test]
fn a_launch_proposes_and_changes_nothing_by_itself() {
    let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(
        launch_from_args(&args(&["--choose", "calamares.loginScreen=aizome", "--early"])).unwrap(),
        Launch { page: None, choose: vec![("calamares.loginScreen".into(), vec!["aizome".into()])], early: Some(true) }
    );
    assert_eq!(launch_from_args(&args(&["--page", "desktops"])).unwrap().page, Some(Page::Desktops));
    for bad in [&["--choose"][..], &["--choose", "x"], &["--choose", "a b=c"], &["--page", "x"]] {
        assert!(launch_from_args(&args(bad)).is_err(), "{bad:?}");
    }
    // No value: the empty one (no one logs in by themselves).
    let no_one = launch_from_args(&args(&["--choose", "calamares.autoLogin="])).unwrap();
    assert_eq!(no_one.choose, [("calamares.autoLogin".to_owned(), vec![String::new()])]);
    assert!(launch_from_args(&args(&["--choose", "a=b", "--choose", "a=c"])).is_err(), "once each");

    // A running Yukimi handed a launch shows what it proposes.
    let (mut h, w, ran) = sample(WORKS);
    h.send(Msg::Launched(args(&["--choose", "calamares.loginScreen=aizome", "--early"])));
    assert_eq!(h.program().page, Page::Desktops);
    assert_eq!(h.program().choice_changes(), [("calamares.loginScreen".to_owned(), vec!["aizome".to_owned()])]);
    assert!(has(&h, w, "Turn on early updates?"));
    assert!(ran.lock().unwrap().is_empty());
    // What the system doesn't offer is only noted.
    h.send(Msg::Launched(args(&["--choose", "services.openssh.enable=true"])));
    h.send(Msg::Launched(args(&["--choose", "calamares.loginScreen=lightdm"])));
    let notes: Vec<&str> = h.program().notes.iter().map(|(_, n)| n.as_str()).collect();
    assert!(notes.contains(&"services.openssh.enable isn't one of this system's choices"), "{notes:?}");
    assert!(notes.iter().any(|n| n.contains("\"lightdm\" isn't one of the choices")), "{notes:?}");
    assert_eq!(h.program().chosen("calamares.loginScreen"), ["aizome"]);
}

#[test]
fn settei_proposes_the_boot_splash_and_apply_writes_it() {
    let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let (mut h, w, ran) = sample(WORKS);
    // What Settei's General → Startup launches.
    h.send(Msg::Launched(args(&["--choose", "calamares.bootSplash.enable=true"])));
    assert_eq!(h.program().page, Page::Desktops);
    assert_eq!(h.program().choice_changes(), [("calamares.bootSplash.enable".to_owned(), vec!["true".to_owned()])]);
    for text in ["Boot splash", "On", "chosen", "Off", "current"] {
        assert!(h.texts(w).iter().any(|t| t.eq_ignore_ascii_case(text)), "{text}: {:?}", h.texts(w));
    }
    assert!(ran.lock().unwrap().is_empty(), "proposing changes nothing");
    h.send(Msg::ApplyChoices);
    let body = h.texts(w).into_iter().find(|t| t.starts_with("Boot splash:")).expect("what changes");
    assert!(body.contains("Boot splash: On, instead of Off."), "{body}");
    assert!(click_last(&mut h, w, "Apply"));
    let expected = Operation::Choose {
        choices: vec![("calamares.bootSplash.enable".into(), vec!["true".into()])],
        what: "the boot splash".into(),
    };
    assert_eq!(ran.lock().unwrap().as_slice(), std::slice::from_ref(&expected));
    assert_eq!(
        expected.helper_args(None),
        ["change", "--choose", "calamares.bootSplash.enable=true", "--mode", "auto"]
    );
    // Only true or false.
    h.send(Msg::Launched(args(&["--choose", "calamares.bootSplash.enable=yes"])));
    let notes: Vec<&str> = h.program().notes.iter().map(|(_, n)| n.as_str()).collect();
    assert!(notes.iter().any(|n| n.contains("\"yes\" isn't one of the choices")), "{notes:?}");
}

#[test]
fn an_automatic_login_the_configuration_already_has_does_not_hold_back_other_choices() {
    use yukimi_system::people::Person;
    use yukimi_system::setup::{Choice, ChoiceValue};
    // The system's own configuration starts the computer straight into
    // "kiosk": an account outside the people Yukimi offers (a system
    // account, say), which the choice reports as it is.
    let mut model = aizome_yukimi::fixture::model();
    model.setup.facts.choices.push(Choice {
        setting: "calamares.autoLogin".into(),
        title: "Log in automatically".into(),
        many: false,
        boolean: false,
        value: ChoiceValue::One("kiosk".into()),
        options: Vec::new(),
        within: None,
        people: true,
    });
    model.setup.facts.offer_people(&[Person { name: "adama".into(), full_name: Some("William Adama".into()) }]);
    model.configured.choices.insert("calamares.autoLogin".into(), vec!["kiosk".into()]);
    let ran = Arc::new(Mutex::new(Vec::new()));
    let seen = ran.clone();
    let runner = Runner::Mock(Arc::new(move |op: &Operation| {
        seen.lock().unwrap().push(op.clone());
        vec![script(WORKS)]
    }));
    let app = Yukimi::with(Source::Sample(Arc::new(model)), runner, Clock::Fixed(aizome_yukimi::fixture::NOW, 21));
    let mut h = Harness::new(app);
    let w = h.window();
    h.send(Msg::Show(Page::Desktops));
    // It shows as the configuration has it, and is no problem to leave.
    assert!(h.program().choice_problems().is_empty(), "{:?}", h.program().choice_problems());
    assert!(has(&h, w, "kiosk"), "{:?}", h.texts(w));
    // Someone Yukimi offers can take its place, and it can be put back,
    // which is no change.
    h.send(pick("calamares.autoLogin", "adama", true));
    assert_eq!(h.program().chosen("calamares.autoLogin"), ["adama"]);
    h.send(pick("calamares.autoLogin", "kiosk", true));
    assert!(h.program().choice_changes().is_empty(), "{:?}", h.program().choice_changes());
    // Another choice is applied alone: what isn't changed isn't written.
    h.send(pick("calamares.bootSplash.enable", "true", true));
    h.send(Msg::ApplyChoices);
    assert!(has(&h, w, "Apply these changes?"), "{:?}", h.texts(w));
    assert!(click_last(&mut h, w, "Apply"));
    let expected = Operation::Choose {
        choices: vec![("calamares.bootSplash.enable".into(), vec!["true".into()])],
        what: "the boot splash".into(),
    };
    assert_eq!(ran.lock().unwrap().as_slice(), std::slice::from_ref(&expected));
}

#[test]
fn a_system_without_choices_offers_no_desktops_page() {
    let mut model = aizome_yukimi::fixture::model();
    model.setup.facts.choices.clear();
    let app = Yukimi::with(
        Source::Sample(Arc::new(model)),
        Runner::Mock(Arc::new(|_| Vec::new())),
        Clock::Fixed(aizome_yukimi::fixture::NOW, 21),
    );
    let h = Harness::new(app);
    let w = h.window();
    assert!(!has(&h, w, "Desktops"));
}

#[test]
fn comparisons_open_a_sheet_drill_into_inputs_and_filter_packages() {
    let (mut h, w, ran) = sample(WORKS);
    h.resize(w, aizome_kit::layout::Size::new(760.0, 520.0));
    h.send(Msg::Show(Page::Updates));
    h.scroll(w, Point::new(600.0, 400.0), Vec2::new(0.0, 400.0));
    assert!(h.click_text(w, "Changes"));
    settle(&mut h, |a| a.comparison.as_ref().is_some_and(|c| c.details.is_some()));
    let sheet = h.program().comparison.as_ref().unwrap().sheet;
    // Input reads can fail without taking away the direct link.
    assert!(has(&h, sheet, "Open commit diff"));
    h.send(Msg::ComparisonLoaded(sheet, Arc::new(aizome_yukimi::fixture::comparison())));
    assert!(has(&h, sheet, "aizome"));
    assert!(h.click_text(sheet, "Inspect"));
    assert_eq!(h.program().comparison.as_ref().unwrap().node().unwrap().name, "aizome");
    assert!(has(&h, sheet, "nixpkgs"));
    assert!(h.click_text(sheet, "Inspect"));
    assert!(h.texts(sheet).iter().any(|t| t.contains("No changed inputs")));
    assert!(h.click_text(sheet, "Back"));
    assert_eq!(h.program().comparison.as_ref().unwrap().node().unwrap().name, "aizome");
    assert!(h.click_text(sheet, "Package changes"));
    h.send(Msg::ComparisonQuery("firefox".into()));
    assert!(has(&h, sheet, "firefox"));
    assert!(!has(&h, sheet, "htop"));
    assert!(h.click_text(sheet, "Source changes"));
    assert_eq!(h.program().comparison.as_ref().unwrap().node().unwrap().name, "aizome");
    assert!(h.click_text(sheet, "Done"));
    assert!(h.program().comparison.is_none());
    // Closing/reopening cannot accept a late result from the old sheet.
    h.send(Msg::InspectChanges("sekka".into()));
    settle(&mut h, |a| a.comparison.as_ref().is_some_and(|c| c.details.is_some()));
    let new_sheet = h.program().comparison.as_ref().unwrap().sheet;
    assert_ne!(sheet, new_sheet);
    h.send(Msg::ComparisonLoaded(sheet, Arc::new(aizome_yukimi::fixture::comparison())));
    assert!(h.program().comparison.as_ref().unwrap().details.as_ref().unwrap().source_error.is_some());
    h.named(new_sheet, aizome_kit::sidestep_ui::NamedKey::Escape, aizome_kit::sidestep_ui::Modifiers::default());
    assert!(h.program().comparison.is_none());
    assert!(ran.lock().unwrap().is_empty(), "inspecting must not run update operations");
}

#[test]
fn authentication_failure_offers_an_explicit_retry_and_runs_it_once() {
    let (mut h, _, ran) = sample(WORKS);
    let operation = Operation::Rollback { generation: 26 };
    // A normal operation opens the sheet. Injecting the result below uses
    // that same sheet, avoiding any fixture-only widget behavior.
    h.send(Msg::Run(operation.clone()));
    settle(&mut h, |a| a.job.as_ref().is_some_and(|j| j.outcome.is_some()));
    let id = h.program().job.as_ref().unwrap().id;
    h.send(Msg::Job(
        id,
        aizome_yukimi::job::JobEvent::AuthorizationFailed(aizome_yukimi::job::AuthorizationFailure::Unavailable),
    ));
    let sheet = h.program().job_sheet.unwrap();
    assert!(has(
        &h,
        sheet,
        "The administrator password dialog is unavailable. Nothing was changed. Try again when it is available."
    ));
    assert!(h.click_text(sheet, "Try Again"));
    settle(&mut h, |a| a.job.as_ref().is_some_and(|j| j.outcome.is_some()));
    assert_eq!(ran.lock().unwrap().as_slice(), [operation.clone(), operation]);
}

#[test]
fn user_profile_overrides_warn_inspect_upgrade_rollback_and_remove_without_root() {
    use std::path::PathBuf;

    use yukimi_store::StorePath;
    use yukimi_system::generations::Generation;
    use yukimi_system::profile::{Element, Shadow, ShadowKind};

    const H1: &str = "0123456789abcdfghijklmnpqrsvwxyz";
    const H2: &str = "zyxwvsrqpnmlkjihgfdcba9876543210";
    const H3: &str = "11111111111111111111111111111111";

    let mut model = aizome_yukimi::fixture::model();
    model.user_profile_path = Some(PathBuf::from("/home/callen/.local/state/nix/profiles/profile"));
    model.user_profile_generations = vec![
        Generation {
            number: 83,
            link: PathBuf::from("/home/callen/.local/state/nix/profiles/profile-83-link"),
            target: StorePath::parse(&format!("/nix/store/{H1}-profile")).unwrap(),
            created: aizome_yukimi::fixture::NOW - 7200,
            nixos_version: None,
            kernel_version: None,
            current: false,
            active: false,
            booted: false,
        },
        Generation {
            number: 84,
            link: PathBuf::from("/home/callen/.local/state/nix/profiles/profile-84-link"),
            target: StorePath::parse(&format!("/nix/store/{H2}-profile")).unwrap(),
            created: aizome_yukimi::fixture::NOW - 60,
            nixos_version: None,
            kernel_version: None,
            current: true,
            active: true,
            booted: false,
        },
    ];
    model.user_packages = vec![
        Element {
            name: "aizome-koe".into(),
            attr_path: None,
            original_url: None,
            url: None,
            priority: Some(5),
            store_paths: vec![StorePath::parse(&format!("/nix/store/{H1}-aizome-koe-0.1.0")).unwrap()],
            active: true,
            commands: vec!["aizome-koe".into()],
            applications: Vec::new(),
            shadows: vec![Shadow {
                kind: ShadowKind::Command,
                name: "aizome-koe".into(),
                user_target: PathBuf::from(format!("/nix/store/{H1}-aizome-koe-0.1.0/bin/aizome-koe")),
                system_target: PathBuf::from(format!("/nix/store/{H2}-aizome-0.1.0/bin/aizome-koe")),
            }],
        },
        Element {
            name: "discord-startup-fix".into(),
            attr_path: None,
            original_url: None,
            url: None,
            priority: Some(5),
            store_paths: vec![StorePath::parse(&format!("/nix/store/{H1}-discord-startup-fix")).unwrap()],
            active: true,
            commands: vec!["Discord".into(), "discord".into()],
            applications: Vec::new(),
            shadows: vec![Shadow {
                kind: ShadowKind::Command,
                name: "discord".into(),
                user_target: PathBuf::from(format!("/nix/store/{H1}-discord-startup-fix/bin/discord")),
                system_target: PathBuf::from(format!("/nix/store/{H2}-discord-1.0.171/bin/discord")),
            }],
        },
        Element {
            name: "just".into(),
            attr_path: Some("legacyPackages.x86_64-linux.just".into()),
            original_url: Some("flake:nixpkgs".into()),
            url: Some("github:NixOS/nixpkgs/abc".into()),
            priority: Some(5),
            store_paths: vec![StorePath::parse(&format!("/nix/store/{H1}-just-1.58.0")).unwrap()],
            active: true,
            commands: vec!["just".into()],
            applications: Vec::new(),
            shadows: Vec::new(),
        },
        Element {
            name: "btop".into(),
            attr_path: Some("legacyPackages.x86_64-linux.btop".into()),
            original_url: Some(format!("path:/nix/store/{H3}-source")),
            url: Some(format!("path:/nix/store/{H3}-source")),
            priority: Some(5),
            store_paths: vec![StorePath::parse(&format!("/nix/store/{H1}-btop-1.4.5")).unwrap()],
            active: true,
            commands: vec!["btop".into()],
            applications: Vec::new(),
            shadows: Vec::new(),
        },
    ];

    let ran = Arc::new(Mutex::new(Vec::new()));
    let record = ran.clone();
    let runner = Runner::Mock(Arc::new(move |op| {
        record.lock().unwrap().push(op.clone());
        vec![Box::new(move || {
            let mut command = std::process::Command::new("sh");
            command.args(["-c", WORKS]);
            Ok(Some(Run { command, as_root: false }))
        })]
    }));
    let mut app = Yukimi::with(Source::Sample(Arc::new(model)), runner, Clock::Fixed(aizome_yukimi::fixture::NOW, 21));
    app.index = Some(Arc::new(aizome_yukimi::fixture::index()));
    let mut h = Harness::new(app);
    let w = h.window();

    // Overview surfaces the system override warning and links directly to Installed.
    assert!(
        h.texts(w).iter().any(|t| t.contains("2 packages in your user Nix profile override the system")),
        "{:?}",
        h.texts(w)
    );
    assert!(h.texts(w).iter().any(|t| t.contains("2 overriding the system")), "{:?}", h.texts(w));
    assert!(h.click_text(w, "Manage in Installed →"));
    assert_eq!(h.program().page, Page::Installed);

    // Updates also warns so users don't wonder why system updates didn't take effect.
    h.send(Msg::Show(Page::Updates));
    assert!(
        h.texts(w).iter().any(|t| t.contains("2 packages in your user Nix profile override the system")),
        "{:?}",
        h.texts(w)
    );

    // Installed shows the override banner, tags, upgrade button, and profile history link.
    h.send(Msg::Show(Page::Installed));
    assert!(has(&h, w, "Remove 2 Overrides…"), "{:?}", h.texts(w));
    assert!(has(&h, w, "overrides system"), "{:?}", h.texts(w));
    assert!(has(&h, w, "older nixpkgs"), "{:?}", h.texts(w));
    assert!(has(&h, w, "Upgrade 1 Flake Package"), "{:?}", h.texts(w));
    assert!(has(&h, w, "Profile history (2) →"), "{:?}", h.texts(w));

    // Inspecting a shadowing store-path package shows both user & system paths and no Upgrade button.
    h.send(Msg::InspectUserPackage("aizome-koe".into()));
    let sheet = h.program().user_package.as_ref().unwrap().0;
    assert!(has(&h, sheet, "OVERRIDES ON THIS SYSTEM"), "{:?}", h.texts(sheet));
    assert!(
        h.texts(sheet).iter().any(|t| t.contains(&format!("/nix/store/{H1}-aizome-koe-0.1.0/bin/aizome-koe"))),
        "{:?}",
        h.texts(sheet)
    );
    assert!(
        h.texts(sheet).iter().any(|t| t.contains(&format!("/nix/store/{H2}-aizome-0.1.0/bin/aizome-koe"))),
        "{:?}",
        h.texts(sheet)
    );
    assert!(!has(&h, sheet, "Upgrade"));
    // Clicking "Remove from Profile…" closes the inspector and asks first with a destructive button.
    assert!(h.click_text(sheet, "Remove from Profile…"), "{:?}", h.texts(sheet));
    assert!(h.program().user_package.is_none());
    assert!(has(&h, w, "Remove aizome-koe from your profile?"), "{:?}", h.texts(w));
    // Pressing Return must not trigger the destructive removal.
    h.named(w, aizome_kit::sidestep_ui::NamedKey::Enter, aizome_kit::sidestep_ui::Modifiers::default());
    assert!(ran.lock().unwrap().is_empty(), "Enter must not trigger destructive removal");
    assert!(click_last(&mut h, w, "Cancel"));
    assert!(ran.lock().unwrap().is_empty());

    // Confirming single-row user-profile removal runs RemoveForMe without root.
    h.send(Msg::Remove(aizome_yukimi::app::Removal::ForMe("aizome-koe".into())));
    assert!(has(&h, w, "Remove aizome-koe from your profile?"), "{:?}", h.texts(w));
    assert!(click_last(&mut h, w, "Remove"));
    settle(&mut h, |a| a.job.as_ref().is_some_and(|j| j.outcome.is_some()));
    h.advance(Duration::from_secs(1));
    assert_eq!(ran.lock().unwrap().as_slice(), [Operation::RemoveForMe { name: "aizome-koe".into() }]);
    assert!(!ran.lock().unwrap()[0].is_system());

    // Inspecting a flake package offers Upgrade and runs it as a non-system user operation.
    h.send(Msg::InspectUserPackage("just".into()));
    let sheet = h.program().user_package.as_ref().unwrap().0;
    assert!(h.click_text(sheet, "Upgrade"));
    settle(&mut h, |a| a.job.as_ref().is_some_and(|j| j.outcome.is_some()));
    h.advance(Duration::from_secs(1));
    assert_eq!(ran.lock().unwrap().last(), Some(&Operation::UpgradeForMe { names: vec!["just".into()] }));
    assert!(!ran.lock().unwrap().last().unwrap().is_system());

    // Inspecting an older Nixpkgs snapshot offers Match System Nixpkgs.
    h.send(Msg::InspectUserPackage("btop".into()));
    let sheet = h.program().user_package.as_ref().unwrap().0;
    assert!(h.click_text(sheet, "Match System Nixpkgs"), "{:?}", h.texts(sheet));
    settle(&mut h, |a| a.job.as_ref().is_some_and(|j| j.outcome.is_some()));
    h.advance(Duration::from_secs(1));
    assert_eq!(
        ran.lock().unwrap().last(),
        Some(&Operation::MatchSystemNixpkgs { name: "btop".into(), attr: "btop".into(), unfree: false })
    );

    // Bulk override removal uses a destructive confirmation modal (Enter does not confirm).
    let before_bulk = ran.lock().unwrap().len();
    h.send(Msg::RemoveUserOverrides);
    assert!(has(&h, w, "Remove 2 overriding packages from your profile?"), "{:?}", h.texts(w));
    h.named(w, aizome_kit::sidestep_ui::NamedKey::Enter, aizome_kit::sidestep_ui::Modifiers::default());
    assert_eq!(ran.lock().unwrap().len(), before_bulk, "Enter must not trigger bulk override removal");
    assert!(click_last(&mut h, w, "Remove"));
    settle(&mut h, |a| a.job.as_ref().is_some_and(|j| j.outcome.is_some()));
    h.advance(Duration::from_secs(1));
    assert_eq!(
        ran.lock().unwrap().last(),
        Some(&Operation::RemoveUserPackages { names: vec!["aizome-koe".into(), "discord-startup-fix".into()] })
    );

    // Profile history sheet lists kept generations and runs rollback and wipe-history as user operations.
    h.send(Msg::OpenUserProfileHistory);
    let sheet = h.program().user_profile_history.unwrap();
    assert!(has(&h, sheet, "Generation 84"), "{:?}", h.texts(sheet));
    assert!(has(&h, sheet, "Generation 83"), "{:?}", h.texts(sheet));
    assert!(h.click_text(sheet, "Return…"));
    assert!(has(&h, w, "Return your profile to generation 83?"), "{:?}", h.texts(w));
    assert!(click_last(&mut h, w, "Return"));
    settle(&mut h, |a| a.job.as_ref().is_some_and(|j| j.outcome.is_some()));
    h.advance(Duration::from_secs(1));
    assert_eq!(ran.lock().unwrap().last(), Some(&Operation::RollbackUserProfile { generation: Some(83) }));

    let before_wipe = ran.lock().unwrap().len();
    h.send(Msg::OpenUserProfileHistory);
    let sheet = h.program().user_profile_history.unwrap();
    assert!(h.click_text(sheet, "Clear Old Generations…"));
    assert!(has(&h, w, "Clear 1 old profile generation?"), "{:?}", h.texts(w));
    h.named(w, aizome_kit::sidestep_ui::NamedKey::Enter, aizome_kit::sidestep_ui::Modifiers::default());
    assert_eq!(ran.lock().unwrap().len(), before_wipe, "Enter must not trigger wipe-history");
    assert!(click_last(&mut h, w, "Clear"));
    settle(&mut h, |a| a.job.as_ref().is_some_and(|j| j.outcome.is_some()));
    assert_eq!(ran.lock().unwrap().last(), Some(&Operation::WipeUserProfileHistory));
    assert!(ran.lock().unwrap().iter().all(|op| !op.is_system()));
}
