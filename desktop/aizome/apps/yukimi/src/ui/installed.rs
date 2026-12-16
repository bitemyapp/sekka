//! What is installed, grouped by why: added with Yukimi, installed by a
//! user for themselves, listed in the configuration by hand, chosen from a
//! catalog the system brings, or part of the system because a desktop or
//! setting brings it.
use std::collections::BTreeSet;

use aizome_kit::prelude::*;
use aizome_kit::{column, row};
use yukimi_config::edit::ListedPackage;
use yukimi_system::profile::{self, Element as ProfileElement, Origin};
use yukimi_system::{human_age, human_size};

use super::widgets::{monogram, tap};
use super::{banner, caption, empty, group, item_row, link, mono, pending, short_list, tag};
use crate::app::{Msg, Page, Removal, Yukimi};
use crate::model::SystemPackage;

/// How many of the system's other packages show before "Show all".
const FIRST_ROWS: usize = 25;
/// A row of the system's packages, and how tall the list of all of them
/// gets before it scrolls.
const SYSTEM_ROW: f64 = 32.0;
const ALL_HEIGHT: f64 = 448.0;

fn remove_button(tooltip: &str, msg: Msg) -> Element<Msg> {
    icon_button(Icon::Trash).plain().on_press(msg).tooltip(tooltip.to_owned()).into()
}

/// A row for a package: its name, what it is (from the index, once there
/// is one) and its version.
fn package_row(
    app: &Yukimi,
    attr: &str,
    fallback: Option<(String, String)>,
    trailing: Vec<Element<Msg>>,
) -> Element<Msg> {
    let found = app.index.as_ref().and_then(|i| i.get(attr));
    let (description, version) = match (found, fallback) {
        (Some(p), _) => (p.description.clone(), p.version.clone()),
        (None, Some((d, v))) => (d, v),
        (None, None) => (String::new(), String::new()),
    };
    let mut right = Vec::new();
    if !version.is_empty() {
        right.push(mono(version).role(Role::Text3).into());
    }
    right.extend(trailing);
    item_row(
        Some(monogram(attr, 28.0)),
        text(attr.to_owned()).weight(600.0).into(),
        (!description.is_empty()).then(|| text(description).size(12.0).role(Role::Text3).into()),
        right,
    )
}

/// What Yukimi added for everyone: packages and programs in `yukimi.nix`.
fn added(app: &Yukimi) -> Element<Msg> {
    let model = &app.model;
    let file = model.setup.packages_file().map(|f| f.display().to_string()).unwrap_or_else(|| "yukimi.nix".into());
    let mine = &model.configured.yukimi;
    let mut rows = Vec::new();
    if mine.is_empty() {
        rows.push(empty("None yet: find applications and packages in Discover."));
    }
    for program in &mine.programs {
        let app_entry = model.catalog.iter().find(|a| a.program.as_ref() == Some(program));
        let name = app_entry.map_or(program.as_str(), |a| a.name.as_str());
        let subtitle = app_entry.map_or_else(|| format!("programs.{program}"), |a| a.description.clone());
        rows.push(item_row(
            Some(monogram(name, 28.0)),
            text(name.to_owned()).weight(600.0).into(),
            Some(text(subtitle).size(12.0).role(Role::Text3).into()),
            vec![
                tag("program", Role::Violet),
                remove_button("Remove for everyone", Msg::Remove(Removal::Program(program.clone()))),
            ],
        ));
    }
    for attr in &mine.packages {
        rows.push(package_row(
            app,
            attr,
            None,
            vec![remove_button("Remove for everyone", Msg::Remove(Removal::Package(attr.clone())))],
        ));
    }
    group(
        "Added with Yukimi",
        Some(format!("For everyone on this computer, kept in {file}.")),
        Some(link("Find more", Msg::Show(Page::Discover))),
        rows,
    )
}

fn user_package_subtitle(app: &Yukimi, element: &ProfileElement) -> (String, Role) {
    let model = &app.model;
    let found = element.package_attr().and_then(|attr| app.index.as_ref().and_then(|i| i.get(attr)));
    let (mut line, role) = if element.shadows_system() {
        let names: Vec<String> = element.shadows.iter().map(|s| s.name.clone()).collect();
        let mut s = format!("Overrides system: {}", short_list(&names, 3));
        if element.origin() == Origin::StorePath {
            s.push_str(" · pinned store path");
        }
        (s, Role::Warning)
    } else if let Some(pkg) = found {
        let mut s = pkg.description.clone();
        if element.from_older_nixpkgs(model.nixpkgs.as_deref()) {
            if !s.is_empty() {
                s.push_str(" · ");
            }
            s.push_str("from an older system Nixpkgs");
        }
        (s, Role::Text3)
    } else if element.origin() == Origin::StorePath {
        let s = if !element.commands.is_empty() {
            format!("Pinned store path · provides {}", short_list(&element.commands, 3))
        } else if !element.applications.is_empty() {
            format!("Pinned store path · provides {}", short_list(&element.applications, 2))
        } else {
            "Pinned store path (doesn't update with the system)".to_owned()
        };
        (s, Role::Text3)
    } else if let Some(url) = &element.original_url {
        let s = if !element.commands.is_empty() {
            format!("{url} · provides {}", short_list(&element.commands, 3))
        } else {
            url.clone()
        };
        (s, Role::Text3)
    } else {
        ("In your user Nix profile".to_owned(), Role::Text3)
    };

    if !element.active {
        line = format!("Inactive · {line}");
    }
    (line, role)
}

fn user_package_row(app: &Yukimi, element: &ProfileElement) -> Element<Msg> {
    let model = &app.model;
    let title = element.display_name().to_owned();
    let (subtitle, subtitle_role) = user_package_subtitle(app, element);
    let version = if !element.version().is_empty() {
        element.version().to_owned()
    } else {
        element
            .package_attr()
            .and_then(|attr| app.index.as_ref().and_then(|i| i.get(attr)))
            .map(|p| p.version.clone())
            .unwrap_or_default()
    };

    let mut right: Vec<Element<Msg>> = Vec::new();
    if !element.active {
        right.push(tag("inactive", Role::Text3));
    }
    if element.shadows_system() {
        right.push(tag("overrides system", Role::Warning));
    } else if element.origin() == Origin::StorePath {
        right.push(tag("pinned build", Role::Text3));
    } else if element.from_older_nixpkgs(model.nixpkgs.as_deref()) {
        right.push(tag("older nixpkgs", Role::Warning));
    }
    if !version.is_empty() {
        right.push(mono(version).role(Role::Text3).into());
    }
    if element.can_upgrade() {
        right.push(
            icon_button(Icon::RefreshCw)
                .plain()
                .on_press(Msg::UpgradeForMe(element.name.clone()))
                .tooltip("Upgrade from its flake")
                .into(),
        );
    }
    right.push(
        icon_button(Icon::Info)
            .plain()
            .on_press(Msg::InspectUserPackage(element.name.clone()))
            .tooltip("Inspect in your profile")
            .into(),
    );
    right.push(remove_button("Remove from your profile", Msg::Remove(Removal::ForMe(element.name.clone()))));

    let mut words = column![text(title.clone()).weight(600.0)].spacing(2.0).width(Fill);
    if !subtitle.is_empty() {
        words = words.push(text(subtitle).size(12.0).role(subtitle_role).wrap());
    }
    let main: Element<Msg> = tap(row![monogram(&title, 28.0), words].spacing(12.0).width(Fill))
        .on_press(Msg::InspectUserPackage(element.name.clone()))
        .named(format!("Inspect {title}"))
        .into();

    container(super::widgets::adapt(main, right, 8.0, 200.0)).padding([8.0, 12.0]).min_height(44.0).width(Fill).into()
}

/// What the current user installed for themselves.
fn just_for_you(app: &Yukimi) -> Element<Msg> {
    let model = &app.model;
    let mut rows = Vec::new();
    if model.user_packages.is_empty() {
        rows.push(empty("None yet."));
    } else {
        // Put packages overriding the running system first so they're obvious immediately.
        let mut elements: Vec<&ProfileElement> = model.user_packages.iter().collect();
        elements.sort_by_key(|e| !e.shadows_system());
        for element in elements {
            rows.push(user_package_row(app, element));
        }
    }

    let description = match &model.user_profile_path {
        Some(path) => {
            let shown = profile::display_path(path);
            let gens = model.user_profile_generations.len();
            let gen_note = match (model.user_profile_current_generation(), gens) {
                (Some(cur), n) if n > 1 => format!(" (generation {}, {n} kept)", cur.number),
                (Some(cur), _) => format!(" (generation {})", cur.number),
                (None, n) if n > 0 => format!(" ({n} kept)"),
                _ => String::new(),
            };
            format!(
                "Installed in {shown}{gen_note}. Takes precedence over system packages on PATH; no password needed."
            )
        }
        None => "Installed into your own profile with nix profile. No password needed.".to_owned(),
    };

    let mut tools: Vec<Element<Msg>> = Vec::new();
    let upgradeable = model.upgradeable_user_packages();
    if !upgradeable.is_empty() {
        let label = if upgradeable.len() == 1 {
            "Upgrade 1 Flake Package".to_owned()
        } else {
            format!("Upgrade {} Flake Packages", upgradeable.len())
        };
        tools.push(
            button(label)
                .plain()
                .compact()
                .icon(Icon::RefreshCw)
                .on_press(Msg::UpgradeAllForMe)
                .tooltip("Run nix profile upgrade on flake-installed packages in your profile")
                .into(),
        );
    }
    if !model.user_profile_generations.is_empty() {
        let label = if model.user_profile_generations.len() == 1 {
            "Profile history (1)".to_owned()
        } else {
            format!("Profile history ({})", model.user_profile_generations.len())
        };
        tools.push(link(&label, Msg::OpenUserProfileHistory));
    }
    let trailing = (!tools.is_empty()).then(|| row(tools).spacing(12.0).into());

    group("Just for you", Some(description), trailing, rows)
}

/// Sheet inspecting one package in the current user's Nix profile: its origin,
/// store paths, exposed commands, any system files it shadows, and actions.
pub fn user_package_sheet(app: &Yukimi, name: &str, sheet: WindowKey) -> Element<Msg> {
    let model = &app.model;
    let Some(element) = model.user_packages.iter().find(|e| e.name == name) else {
        return container(
            column![
                text("Package no longer in your profile").size(17.0).weight(700.0),
                row![spacer(), button("Close").cancel().on_press(Msg::CloseSheet(sheet))].width(Fill),
            ]
            .spacing(12.0)
            .width(Fill),
        )
        .padding(20.0)
        .width(520.0)
        .into();
    };

    let title = element.display_name().to_owned();
    let version = element.version();
    let subtitle_mono = match (version.is_empty(), element.name == title) {
        (false, true) => version.to_owned(),
        (false, false) => format!("{} · {}", element.name, version),
        (true, _) => element.name.clone(),
    };

    let mut header = column![
        row![
            monogram(&title, 48.0),
            column![text(title.clone()).size(20.0).weight(700.0), mono(subtitle_mono)].spacing(3.0),
        ]
        .spacing(14.0),
    ]
    .spacing(10.0)
    .width(Fill);

    let mut badges: Vec<Element<Msg>> = vec![tag("just for you", Role::Accent)];
    if element.shadows_system() {
        badges.push(tag("overrides system", Role::Warning));
    }
    match element.origin() {
        Origin::Flake => badges.push(tag("flake", Role::Accent)),
        Origin::PinnedFlake => badges.push(tag(
            if element.from_older_nixpkgs(model.nixpkgs.as_deref()) { "older nixpkgs" } else { "pinned flake" },
            if element.from_older_nixpkgs(model.nixpkgs.as_deref()) { Role::Warning } else { Role::Text3 },
        )),
        Origin::StorePath => {
            badges.push(tag("pinned store path", if element.shadows_system() { Role::Warning } else { Role::Text3 }))
        }
    }
    if !element.active {
        badges.push(tag("inactive", Role::Text3));
    }
    header = header.push(row(badges).spacing(6.0));

    let mut body = column(Vec::new()).spacing(14.0).width(Fill);
    if element.shadows_system() {
        body = body.push(banner(
            Icon::TriangleAlert,
            Role::Warning,
            "Your user Nix profile comes ahead of /run/current-system/sw in your session, so these system files are \
             hidden behind your profile's copy until this package is removed."
                .to_owned(),
        ));
        let shadow_rows: Vec<Element<Msg>> = element
            .shadows
            .iter()
            .map(|s| {
                column![
                    row![text(s.name.clone()).mono().weight(600.0), spacer(), tag(s.kind.label(), Role::Warning),]
                        .spacing(8.0)
                        .width(Fill),
                    row![
                        text("Your profile").size(11.5).role(Role::Text3).width(84.0),
                        text(s.user_target.display().to_string()).mono().size(11.5).width(Fill).wrap().selectable(),
                    ]
                    .spacing(8.0)
                    .width(Fill),
                    row![
                        text("System").size(11.5).role(Role::Text3).width(84.0),
                        text(s.system_target.display().to_string()).mono().size(11.5).width(Fill).wrap().selectable(),
                    ]
                    .spacing(8.0)
                    .width(Fill),
                ]
                .spacing(4.0)
                .padding([8.0, 12.0])
                .width(Fill)
                .into()
            })
            .collect();
        body =
            body.push(column![caption("Overrides on this system"), super::list(shadow_rows)].spacing(6.0).width(Fill));
    }

    let fact = |label: &str, value: String| -> Element<Msg> {
        row![
            text(label.to_owned()).size(12.0).role(Role::Text3).width(104.0),
            text(value).mono().size(12.0).width(Fill).wrap().selectable(),
        ]
        .spacing(10.0)
        .padding([7.0, 12.0])
        .width(Fill)
        .into()
    };

    let mut facts: Vec<Element<Msg>> = Vec::new();
    facts.push(fact("Entry name", element.name.clone()));
    let origin_text = match element.origin() {
        Origin::Flake => "Unlocked flake (upgrades with nix profile upgrade)".to_owned(),
        Origin::PinnedFlake if element.from_older_nixpkgs(model.nixpkgs.as_deref()) => {
            "Pinned to an older system Nixpkgs snapshot".to_owned()
        }
        Origin::PinnedFlake => "Pinned flake or Nixpkgs snapshot".to_owned(),
        Origin::StorePath => "Pinned Nix store path (never updates automatically)".to_owned(),
    };
    facts.push(fact("Origin", origin_text));
    if let Some(path) = &model.user_profile_path {
        facts.push(fact("Profile", profile::display_path(path)));
    }
    if let Some(url) = &element.original_url {
        facts.push(fact("Flake", url.clone()));
    }
    if let Some(url) = &element.url
        && element.original_url.as_deref() != Some(url.as_str())
    {
        facts.push(fact("Locked URL", url.clone()));
    }
    if let Some(attr) = &element.attr_path {
        facts.push(fact("Attribute", attr.clone()));
    }
    if let Some(priority) = element.priority {
        facts.push(fact("Priority", priority.to_string()));
    }
    if !element.commands.is_empty() {
        facts.push(fact("Commands", element.commands.join(", ")));
    }
    if !element.applications.is_empty() {
        facts.push(fact("Desktop apps", element.applications.join(", ")));
    }
    for (i, sp) in element.store_paths.iter().enumerate() {
        let label = if i == 0 { "Store path" } else { "" };
        facts.push(fact(label, sp.as_str().to_owned()));
    }
    body = body.push(column![caption("Profile entry"), super::list(facts)].spacing(6.0).width(Fill));

    let mut actions =
        row![button("Close").cancel().on_press(Msg::CloseSheet(sheet)), spacer()].spacing(8.0).width(Fill);
    if element.can_upgrade() {
        actions = actions.push(
            button("Upgrade")
                .icon(Icon::RefreshCw)
                .on_press(Msg::UpgradeForMe(element.name.clone()))
                .tooltip("Fetch and switch to the latest build from its flake"),
        );
    } else if element.from_older_nixpkgs(model.nixpkgs.as_deref()) {
        actions = actions.push(
            button("Match System Nixpkgs")
                .icon(Icon::RefreshCw)
                .on_press(Msg::MatchSystemNixpkgs(element.name.clone()))
                .tooltip("Rebuild this package from the running system's Nixpkgs"),
        );
    }
    actions = actions.push(
        button("Remove from Profile…")
            .destructive()
            .icon(Icon::Trash)
            .on_press(Msg::Remove(Removal::ForMe(element.name.clone()))),
    );

    let content = column![header, scroll(body).width(Fill).height(Fill), divider().edge(Edge::Line), actions,]
        .spacing(12.0)
        .width(Fill)
        .height(Fill);
    container(content).padding(20.0).width(640.0).height(580.0).into()
}

/// Sheet listing the current user's Nix profile generations, with rollback and
/// history clean-up actions (no administrator password required).
pub fn user_profile_history_sheet(app: &Yukimi, sheet: WindowKey) -> Element<Msg> {
    let model = &app.model;
    let path_note =
        model.user_profile_path.as_deref().map(profile::display_path).unwrap_or_else(|| "~/.nix-profile".to_owned());

    let mut top_actions: Vec<Element<Msg>> = Vec::new();
    if model.user_profile_can_rollback() {
        top_actions.push(
            button("Roll Back to Previous…")
                .icon(Icon::Undo2)
                .on_press(Msg::RollbackUserProfile(None))
                .tooltip("Switch your user profile back to its previous generation")
                .into(),
        );
    }
    if model.user_profile_old_generations() > 0 {
        top_actions.push(
            button("Clear Old Generations…")
                .destructive()
                .icon(Icon::Trash)
                .on_press(Msg::WipeUserProfileHistory)
                .tooltip("Delete non-current generations of your user profile")
                .into(),
        );
    }

    let mut rows: Vec<Element<Msg>> = Vec::new();
    if model.user_profile_generations.is_empty() {
        rows.push(empty("No profile generations found."));
    } else {
        for generation in model.user_profile_generations.iter().rev() {
            let mut trailing: Vec<Element<Msg>> = Vec::new();
            if generation.current {
                trailing.push(tag("current", Role::Success));
            } else {
                trailing.push(
                    button("Return…")
                        .compact()
                        .icon(Icon::Undo2)
                        .on_press(Msg::RollbackUserProfile(Some(generation.number)))
                        .into(),
                );
            }
            let meta = if generation.created > 0 {
                format!("{}  ·  {}", human_age(generation.created, app.now()), generation.target.hash())
            } else {
                generation.target.hash().to_owned()
            };
            rows.push(item_row(
                None,
                text(format!("Generation {}", generation.number)).weight(600.0).into(),
                Some(text(meta).mono().size(11.5).role(Role::Text3).into()),
                trailing,
            ));
        }
    }

    let mut content = column![
        text("Your Nix Profile History").size(18.0).weight(700.0),
        text(format!(
            "Kept versions of {path_note}. Every nix profile change saves the previous generation here. Returning or \
             clearing old generations only affects your own profile and needs no password."
        ))
        .size(12.5)
        .role(Role::Text2)
        .wrap(),
    ]
    .spacing(12.0)
    .width(Fill)
    .height(Fill);

    if !top_actions.is_empty() {
        content = content.push(row(top_actions).spacing(8.0));
    }

    content = content
        .push(scroll(super::list(rows)).width(Fill).height(Fill))
        .push(divider().edge(Edge::Line))
        .push(row![spacer(), button("Close").cancel().on_press(Msg::CloseSheet(sheet))].width(Fill));

    container(content).padding(20.0).width(620.0).height(480.0).into()
}

/// A package list written in the main configuration file: for everyone
/// (`user` is `None`) or for one user.
fn listed(app: &Yukimi, entries: &[ListedPackage], user: Option<&str>) -> Option<Element<Msg>> {
    if entries.is_empty() {
        return None;
    }
    let file = app.model.setup.main_name().unwrap_or_else(|| "configuration.nix".into());
    let (title, description) = match user {
        None => ("In your configuration", format!("environment.systemPackages in {file}, for everyone.")),
        Some(user) => ("In your configuration, for you", format!("users.users.{user}.packages in {file}.")),
    };
    let rows = entries
        .iter()
        .map(|entry| match &entry.attr {
            // Something more than a name: shown as written, changed by hand.
            None => item_row(
                Some(monogram(&entry.text, 28.0)),
                text(entry.text.clone()).mono().size(12.0).into(),
                Some(
                    text("Written as an expression, so change it in the file itself.")
                        .size(12.0)
                        .role(Role::Text3)
                        .into(),
                ),
                Vec::new(),
            ),
            Some(attr) => package_row(
                app,
                attr,
                None,
                vec![remove_button(
                    &format!("Take it out of {file}"),
                    Msg::Remove(Removal::Listed { attr: attr.clone(), user: user.map(str::to_owned) }),
                )],
            ),
        })
        .collect();
    Some(group(title, Some(description), None, rows))
}

/// Applications chosen from each catalog the system brings.
fn chosen(app: &Yukimi) -> Vec<Element<Msg>> {
    let model = &app.model;
    let mut groups = Vec::new();
    for source in &model.setup.facts.catalogs {
        let Some(setting) = &source.setting else { continue };
        let Some(ids) = model.configured.settings.get(setting).filter(|ids| !ids.is_empty()) else { continue };
        let rows = ids
            .iter()
            .map(|id| {
                let entry = model.catalog.iter().find(|a| a.id == *id && a.setting.as_ref() == Some(setting));
                let name = entry.map_or(id.as_str(), |a| a.name.as_str()).to_owned();
                let mut right = Vec::new();
                if let Some(a) = entry {
                    right.push(tag(&a.category, Role::Text3));
                }
                right.push(remove_button(
                    "Remove for everyone",
                    Msg::Remove(Removal::App { setting: setting.clone(), id: id.clone(), name: name.clone() }),
                ));
                item_row(
                    Some(monogram(&name, 28.0)),
                    text(name).weight(600.0).into(),
                    entry.map(|a| text(a.description.clone()).size(12.0).role(Role::Text3).into()),
                    right,
                )
            })
            .collect();
        groups.push(group(
            source.title.as_deref().unwrap_or("Applications chosen for this system"),
            Some(format!("Listed in {setting}, for everyone on this computer.")),
            None,
            rows,
        ));
    }
    groups
}

fn system_row(package: &SystemPackage) -> Element<Msg> {
    row![
        text(package.name.clone()).weight(500.0).width(Length::fill_portion::<3>()),
        text(package.version.clone()).mono().size(12.0).role(Role::Text3).width(Length::fill_portion::<2>()),
        mono(human_size(package.size)).width(72.0),
    ]
    .spacing(12.0)
    .padding([6.0, 12.0])
    .width(Fill)
    .into()
}

/// Everything else the running system has.
fn the_rest(app: &Yukimi) -> Element<Msg> {
    let model = &app.model;
    let filter: Element<Msg> =
        search_field(&app.filter).placeholder("Filter").on_change(Msg::Filter).id("filter").width(220.0).into();
    let Some(store) = &model.store else {
        return group("Part of the system", None, Some(filter), vec![pending("Reading what the system has…")]);
    };
    // Packages shown in the groups above don't show again here.
    let configured = &model.configured;
    let named: BTreeSet<&str> = configured
        .yukimi
        .packages
        .iter()
        .chain(configured.system.iter().chain(&configured.user).filter_map(|p| p.attr.as_ref()))
        .map(|attr| attr.rsplit('.').next().unwrap_or(attr))
        .collect();
    let rest: Vec<&SystemPackage> = store.system_packages.iter().filter(|p| !named.contains(p.name.as_str())).collect();
    let needle = app.filter.trim().to_lowercase();
    let matching: Vec<&SystemPackage> =
        rest.iter().copied().filter(|p| needle.is_empty() || p.name.to_lowercase().contains(&needle)).collect();
    if app.show_all && matching.len() > FIRST_ROWS {
        // All of them, in a list that builds only the rows in sight.
        let shown: std::rc::Rc<Vec<SystemPackage>> = std::rc::Rc::new(matching.iter().map(|p| (*p).clone()).collect());
        let height = (shown.len() as f64 * SYSTEM_ROW).min(ALL_HEIGHT);
        let all = virtual_list(shown.len(), SYSTEM_ROW, move |i| system_row(&shown[i])).height(height);
        let description =
            format!("{} packages your desktops and settings bring. They come and go with those settings.", rest.len());
        return group("Part of the system", Some(description), Some(filter), vec![all.into()]);
    }
    let limit = FIRST_ROWS;
    let mut rows: Vec<Element<Msg>> = matching.iter().take(limit).map(|p| system_row(p)).collect();
    if matching.is_empty() {
        rows.push(empty(&format!("Nothing called “{}” is part of the system.", app.filter.trim())));
    } else if matching.len() > limit {
        rows.push(
            tap(row![
                text(format!("Show all {}", matching.len())).role(Role::Accent),
                spacer(),
                icon(Icon::ChevronDown).size(14.0).role(Role::Text3)
            ]
            .width(Fill)
            .height(22.0))
            .padding([6.0, 12.0])
            .on_press(Msg::ShowAll)
            .named("Show all")
            .into(),
        );
    }
    group(
        "Part of the system",
        Some(format!(
            "{} packages your desktops and settings bring. They come and go with those settings.",
            rest.len()
        )),
        Some(filter),
        rows,
    )
}

pub fn page(app: &Yukimi) -> Element<Msg> {
    let model = &app.model;
    let mut c = column(Vec::new()).spacing(22.0).width(Fill);
    if let Some(why) = model.cannot_change_system() {
        let words = if model.paths.elsewhere {
            why
        } else {
            format!("{why}. Add ./yukimi.nix to its imports to install for everyone.")
        };
        c = c.push(banner(Icon::TriangleAlert, Role::Warning, words));
    }
    let shadowing = model.shadowing_user_packages();
    if !shadowing.is_empty() {
        let label = if shadowing.len() == 1 {
            "Remove Override…".to_owned()
        } else {
            format!("Remove {} Overrides…", shadowing.len())
        };
        if let Some(warning) =
            super::shadow_banner(app, button(label).icon(Icon::Trash).on_press(Msg::RemoveUserOverrides).into())
        {
            c = c.push(warning);
        }
    }
    c = c.push(added(app));
    c = c.push(just_for_you(app));
    if let Some(g) = listed(app, &model.configured.system, None) {
        c = c.push(g);
    }
    if let Some(g) = listed(app, &model.configured.user, Some(&model.user)) {
        c = c.push(g);
    }
    for g in chosen(app) {
        c = c.push(g);
    }
    c.push(the_rest(app)).into()
}
