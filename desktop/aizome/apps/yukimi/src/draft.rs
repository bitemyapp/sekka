//! Staged declarative system changes and read-only lossless Nix diff previews.
//!
//! Installing for everyone, removing system packages or catalog applications,
//! and changing Desktops settings all accumulate into a single [`Draft`].
//! Nothing is written to `/etc/nixos` until the user reviews the summary and
//! exact Nix configuration diff and clicks **Apply**, which sends one combined
//! `yukimi-helper change` transaction.
use std::collections::{BTreeMap, BTreeSet};

use aizome_kit::theme::Role;
use yukimi_config::packages::Choices;
use yukimi_config::{edit, packages};
use yukimi_system::catalog::{self, Application};
use yukimi_system::setup::Setup;

use crate::app::{Removal, option_title, words};
use crate::model::{Model, unreadable};
use crate::ops::{Operation, SystemChange};

/// How a catalog application or Nixpkgs package stands relative to the
/// configured system and the current [`Draft`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PendingState {
    /// Installed in the system and not staged for removal.
    Installed,
    /// Installed in the system and staged to be removed.
    Removing,
    /// Not installed and staged to be added.
    Adding,
    /// Not installed and not staged.
    Available,
}

/// One staged change that can be undone individually from the Review sheet or
/// from the page where it was staged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UndoItem {
    AddPackage(String),
    RemovePackage(String),
    AddProgram(String),
    RemoveProgram(String),
    AddApp { setting: String, id: String },
    RemoveApp { setting: String, id: String },
    UnlistSystem(String),
    UnlistUser { user: String, attr: String },
    Choice(String),
}

/// Sections shown in the Review sheet's Summary tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewGroup {
    Installing,
    Removing,
    Desktops,
}

/// One plain-language row in the Review sheet's Summary tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewEntry {
    pub group: ReviewGroup,
    pub title: String,
    pub detail: String,
    pub tag_label: &'static str,
    pub tag_role: Role,
    pub undo: UndoItem,
}

/// All declarative system changes staged across Yukimi and not applied yet.
///
/// Self-cancelling by construction: adding an item staged for removal cancels
/// the removal, removing an item staged to add cancels the addition, and
/// setting a choice back to what the configuration already has drops it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Draft {
    pub add_packages: BTreeSet<String>,
    pub remove_packages: BTreeSet<String>,
    pub add_programs: BTreeSet<String>,
    pub remove_programs: BTreeSet<String>,
    pub add_apps: BTreeMap<String, BTreeSet<String>>,
    pub remove_apps: BTreeMap<String, BTreeSet<String>>,
    pub unlist_system: BTreeSet<String>,
    pub unlist_user: BTreeSet<(String, String)>,
    /// System choices (`programs.yukimi.choices`), each setting's values in full.
    pub choices: BTreeMap<String, Vec<String>>,
    /// Choices Yukimi moved by itself (a default desktop whose desktop was
    /// unchecked), to restore if what they were returns.
    moved_choices: BTreeSet<String>,
    /// The requirements each staged catalog application, by setting and
    /// id, put in the draft (Rustup's Build tools): what undoing it takes
    /// back, unless another staged application put them there too. Never
    /// what was staged on its own.
    brought: BTreeMap<(String, String), BTreeSet<String>>,
}

impl Draft {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn is_empty(&self, model: &Model) -> bool {
        self.add_packages.is_empty()
            && self.remove_packages.is_empty()
            && self.add_programs.is_empty()
            && self.remove_programs.is_empty()
            && self.add_apps.is_empty()
            && self.remove_apps.is_empty()
            && self.unlist_system.is_empty()
            && self.unlist_user.is_empty()
            && self.choice_changes(model).is_empty()
    }

    /// How many staged additions are pending (for sidebar badges).
    pub fn pending_adds_count(&self) -> usize {
        self.add_packages.len() + self.add_programs.len() + self.add_apps.values().map(BTreeSet::len).sum::<usize>()
    }

    /// How many staged removals are pending (for sidebar badges).
    pub fn pending_removes_count(&self) -> usize {
        self.remove_packages.len()
            + self.remove_programs.len()
            + self.remove_apps.values().map(BTreeSet::len).sum::<usize>()
            + self.unlist_system.len()
            + self.unlist_user.len()
    }

    /// Total number of distinct staged items shown in the Review summary.
    pub fn count(&self, model: &Model) -> usize {
        self.pending_adds_count() + self.pending_removes_count() + self.choice_changes(model).len()
    }

    /// Drop staged entries that already match a freshly reloaded `model`.
    pub fn reconcile(&mut self, model: &Model) {
        let configured = &model.configured;
        self.add_packages.retain(|p| !configured.yukimi.packages.contains(p));
        self.remove_packages.retain(|p| configured.yukimi.packages.contains(p));
        self.add_programs.retain(|p| !configured.yukimi.programs.contains(p));
        self.remove_programs.retain(|p| configured.yukimi.programs.contains(p));
        self.add_apps.retain(|setting, ids| {
            let current = configured.settings.get(setting);
            ids.retain(|id| !current.is_some_and(|list| list.contains(id)));
            !ids.is_empty()
        });
        self.remove_apps.retain(|setting, ids| {
            let current = configured.settings.get(setting);
            ids.retain(|id| current.is_some_and(|list| list.contains(id)));
            !ids.is_empty()
        });
        self.unlist_system.retain(|attr| configured.system.iter().any(|p| p.attr.as_deref() == Some(attr.as_str())));
        self.unlist_user.retain(|(user, attr)| {
            *user == model.user && configured.user.iter().any(|p| p.attr.as_deref() == Some(attr.as_str()))
        });
        self.choices.retain(|setting, values| configured.choices.get(setting) != Some(values));
        self.moved_choices.retain(|setting| self.choices.contains_key(setting));
        let add_apps = &self.add_apps;
        let staged = |setting: &str, id: &str| add_apps.get(setting).is_some_and(|ids| ids.contains(id));
        self.brought.retain(|(setting, id), requirements| {
            requirements.retain(|r| staged(setting, r));
            staged(setting, id) && !requirements.is_empty()
        });
    }

    // Staging and unstaging packages, applications, and removals.

    /// Stage a Nixpkgs attribute to be installed for everyone (or cancel a
    /// pending removal of it). Packages that require a system program route
    /// through their catalog application automatically.
    pub fn stage_package(&mut self, model: &Model, attr: &str) -> bool {
        if let Some(app) = catalog::needing_system(&model.catalog, attr) {
            return self.stage_app(model, app);
        }
        if self.unlist_system.remove(attr) || self.remove_packages.remove(attr) {
            return true;
        }
        let configured = &model.configured;
        if configured.yukimi.packages.iter().any(|p| p == attr)
            || configured.system.iter().any(|p| p.attr.as_deref() == Some(attr))
        {
            return false;
        }
        self.add_packages.insert(attr.to_owned())
    }

    /// Undo a pending add or remove for a Nixpkgs attribute.
    pub fn unstage_package(&mut self, model: &Model, attr: &str) -> bool {
        if let Some(app) = catalog::needing_system(&model.catalog, attr) {
            return self.unstage_app(model, app);
        }
        let removed_add = self.add_packages.remove(attr);
        let removed_rm = self.remove_packages.remove(attr);
        let removed_unlist = self.unlist_system.remove(attr);
        removed_add || removed_rm || removed_unlist
    }

    /// Stage a catalog application to be installed for everyone (or cancel a
    /// pending removal of it).
    pub fn stage_app(&mut self, model: &Model, app: &Application) -> bool {
        if app.unavailable.is_some() {
            return false;
        }
        if let Some(setting) = &app.setting {
            let mut changed = false;
            let configured = model.configured.settings.get(setting);
            let implicitly_installed =
                setting == "calamares.applications" && model.installer_applications.contains(&app.id);
            for id in std::iter::once(&app.id).chain(&app.requires) {
                if remove_from_map_set(&mut self.remove_apps, setting, id) {
                    changed = true;
                } else if id == &app.id && implicitly_installed {
                    continue;
                } else if !configured.is_some_and(|ids| ids.contains(id)) {
                    let added = self.add_apps.entry(setting.clone()).or_default().insert(id.clone());
                    changed |= added;
                    if id != &app.id && (added || self.brought_by_any(setting, id)) {
                        self.brought.entry((setting.clone(), app.id.clone())).or_default().insert(id.clone());
                    }
                }
            }
            return changed;
        }
        let mine = &model.configured.yukimi;
        let mut changed = false;
        for pkg in &app.packages {
            if self.remove_packages.remove(pkg) || self.unlist_system.remove(pkg) {
                changed = true;
            } else if !mine.packages.contains(pkg)
                && !model.configured.system.iter().any(|p| p.attr.as_deref() == Some(pkg.as_str()))
            {
                changed |= self.add_packages.insert(pkg.clone());
            }
        }
        if let Some(program) = &app.program {
            if self.remove_programs.remove(program) {
                changed = true;
            } else if !mine.programs.contains(program) {
                changed |= self.add_programs.insert(program.clone());
            }
        }
        changed
    }

    /// Undo a pending add or remove for a catalog application.
    pub fn unstage_app(&mut self, model: &Model, app: &Application) -> bool {
        if let Some(setting) = &app.setting {
            if remove_from_map_set(&mut self.remove_apps, setting, &app.id) {
                return true;
            }
            return self.unstage_catalog_id(model, setting, &app.id);
        }
        let mut changed = false;
        if let Some(program) = &app.program {
            changed |= self.add_programs.remove(program);
            changed |= self.remove_programs.remove(program);
        }
        for pkg in &app.packages {
            changed |= self.add_packages.remove(pkg);
            changed |= self.remove_packages.remove(pkg);
            changed |= self.unlist_system.remove(pkg);
        }
        changed
    }

    /// Take `id` out of what is to be added to `setting`, with the
    /// requirements only it brought, and every staged application that
    /// needs it: one installed without what it requires doesn't work.
    fn unstage_catalog_id(&mut self, model: &Model, setting: &str, id: &str) -> bool {
        if !remove_from_map_set(&mut self.add_apps, setting, id) {
            return false;
        }
        for requirement in self.brought.remove(&(setting.to_owned(), id.to_owned())).unwrap_or_default() {
            if !self.brought_by_any(setting, &requirement) {
                self.unstage_catalog_id(model, setting, &requirement);
            }
        }
        self.unstage_dependents(model, setting, id);
        true
    }

    /// Unstage every application staged for `setting` that requires `id`,
    /// which is no longer to be there.
    fn unstage_dependents(&mut self, model: &Model, setting: &str, id: &str) {
        let dependents: Vec<String> = self
            .add_apps
            .get(setting)
            .into_iter()
            .flatten()
            .filter(|other| {
                model
                    .catalog
                    .iter()
                    .find(|a| a.setting.as_deref() == Some(setting) && a.id == **other)
                    .is_some_and(|a| a.requires.iter().any(|r| r == id))
            })
            .cloned()
            .collect();
        for other in dependents {
            self.unstage_catalog_id(model, setting, &other);
        }
    }

    /// Whether a staged application put `id` in the draft as one of its
    /// requirements.
    fn brought_by_any(&self, setting: &str, id: &str) -> bool {
        self.brought.iter().any(|((s, _), requirements)| s == setting && requirements.contains(id))
    }

    /// The staged applications that brought `id` in, by name.
    fn needed_by(&self, model: &Model, setting: &str, id: &str) -> Vec<String> {
        self.brought
            .iter()
            .filter(|((s, _), requirements)| s == setting && requirements.contains(id))
            .map(|((s, app), _)| catalog_app_name(model, Some(s), app))
            .collect()
    }

    /// Stage a system removal (or cancel a pending addition of the same item).
    /// Returns `false` for `Removal::ForMe`, which remains immediate.
    pub fn stage_removal(&mut self, model: &Model, removal: &Removal) -> bool {
        match removal {
            Removal::ForMe(_) => false,
            Removal::Program(program) => {
                if self.add_programs.remove(program) {
                    return true;
                }
                model.configured.yukimi.programs.contains(program) && self.remove_programs.insert(program.clone())
            }
            Removal::Package(attr) => {
                if self.add_packages.remove(attr) {
                    return true;
                }
                model.configured.yukimi.packages.contains(attr) && self.remove_packages.insert(attr.clone())
            }
            Removal::Listed { attr, user: None } => {
                model.configured.system.iter().any(|p| p.attr.as_deref() == Some(attr.as_str()))
                    && self.unlist_system.insert(attr.clone())
            }
            Removal::Listed { attr, user: Some(user) } => {
                model.user == *user
                    && model.configured.user.iter().any(|p| p.attr.as_deref() == Some(attr.as_str()))
                    && self.unlist_user.insert((user.clone(), attr.clone()))
            }
            Removal::App { setting, id, .. } => {
                if self.unstage_catalog_id(model, setting, id) {
                    return true;
                }
                let staged = model.configured.settings.get(setting).is_some_and(|ids| ids.contains(id))
                    && self.remove_apps.entry(setting.clone()).or_default().insert(id.clone());
                if staged {
                    self.unstage_dependents(model, setting, id);
                }
                staged
            }
        }
    }

    /// Undo one specific staged item.
    pub fn undo(&mut self, model: &Model, item: &UndoItem) -> bool {
        match item {
            UndoItem::AddPackage(attr) => self.add_packages.remove(attr),
            UndoItem::RemovePackage(attr) => self.remove_packages.remove(attr),
            UndoItem::AddProgram(program) => self.add_programs.remove(program),
            UndoItem::RemoveProgram(program) => self.remove_programs.remove(program),
            UndoItem::AddApp { setting, id } => self.unstage_catalog_id(model, setting, id),
            UndoItem::RemoveApp { setting, id } => remove_from_map_set(&mut self.remove_apps, setting, id),
            UndoItem::UnlistSystem(attr) => self.unlist_system.remove(attr),
            UndoItem::UnlistUser { user, attr } => self.unlist_user.remove(&(user.clone(), attr.clone())),
            UndoItem::Choice(setting) => self.undo_choice(model, setting),
        }
    }

    // State queries for Discover and Installed views.

    pub fn app_state(&self, model: &Model, app: &Application, system: &BTreeSet<&str>) -> PendingState {
        if let Some(setting) = &app.setting {
            if self.add_apps.get(setting).is_some_and(|ids| ids.contains(&app.id)) {
                return PendingState::Adding;
            }
            if self.remove_apps.get(setting).is_some_and(|ids| ids.contains(&app.id)) {
                return PendingState::Removing;
            }
            return if model.app_installed(app, system) { PendingState::Installed } else { PendingState::Available };
        }
        if let Some(program) = &app.program {
            if self.add_programs.contains(program) {
                return PendingState::Adding;
            }
            if self.remove_programs.contains(program) {
                return PendingState::Removing;
            }
            return if model.app_installed(app, system) { PendingState::Installed } else { PendingState::Available };
        }
        if !app.packages.is_empty() {
            if app.packages.iter().any(|p| self.add_packages.contains(p))
                && app.packages.iter().all(|p| {
                    self.add_packages.contains(p)
                        || model.configured.yukimi.packages.contains(p)
                        || system.contains(p.rsplit('.').next().unwrap_or(p))
                })
            {
                return PendingState::Adding;
            }
            if app.packages.iter().any(|p| self.remove_packages.contains(p) || self.unlist_system.contains(p)) {
                return PendingState::Removing;
            }
        }
        if model.app_installed(app, system) { PendingState::Installed } else { PendingState::Available }
    }

    pub fn package_state(&self, model: &Model, attr: &str, system: &BTreeSet<&str>) -> PendingState {
        if let Some(app) = catalog::needing_system(&model.catalog, attr) {
            return self.app_state(model, app, system);
        }
        if self.add_packages.contains(attr) {
            return PendingState::Adding;
        }
        if self.remove_packages.contains(attr) || self.unlist_system.contains(attr) {
            return PendingState::Removing;
        }
        let configured = &model.configured;
        if configured.yukimi.packages.iter().any(|p| p == attr)
            || configured.system.iter().any(|p| p.attr.as_deref() == Some(attr))
        {
            PendingState::Installed
        } else {
            PendingState::Available
        }
    }

    // Desktops choices.

    /// What `setting` is to be: the choice staged here, else what the
    /// configuration says.
    pub fn chosen(&self, model: &Model, setting: &str) -> Vec<String> {
        self.choices.get(setting).or_else(|| model.configured.choices.get(setting)).cloned().unwrap_or_default()
    }

    /// Choices staged here that differ from the configuration, in the order
    /// the system declares them.
    pub fn choice_changes(&self, model: &Model) -> Vec<(String, Vec<String>)> {
        model
            .setup
            .facts
            .choices
            .iter()
            .filter_map(|c| {
                let values = self.choices.get(&c.setting)?;
                (model.configured.choices.get(&c.setting) != Some(values)).then(|| (c.setting.clone(), values.clone()))
            })
            .collect()
    }

    /// Why the choices as made can't be applied: one outside the choice it
    /// must be within, or an option without what it needs.
    pub fn choice_problems(&self, model: &Model) -> Vec<String> {
        self.problems_with_settings(model).into_iter().map(|(problem, _)| problem).collect()
    }

    /// The [`choice_problems`](Self::choice_problems) that a choice staged
    /// here is part of: these hold the draft back. The others were in the
    /// configuration before Yukimi changed anything, and need not stop an
    /// unrelated change: the build says whether they matter, where Yukimi
    /// may be stricter than the system (a desktop's old name it accepts).
    pub fn blocking_choice_problems(&self, model: &Model) -> Vec<String> {
        let changed: BTreeSet<String> = self.choice_changes(model).into_iter().map(|(setting, _)| setting).collect();
        self.problems_with_settings(model)
            .into_iter()
            .filter(|(_, settings)| settings.iter().any(|s| changed.contains(s)))
            .map(|(problem, _)| problem)
            .collect()
    }

    /// Each choice problem, with the settings it is about.
    fn problems_with_settings(&self, model: &Model) -> Vec<(String, Vec<String>)> {
        let choices = &model.setup.facts.choices;
        let title = |setting: &str| {
            choices.iter().find(|c| c.setting == setting).map_or(setting.to_owned(), |c| c.title.clone())
        };
        let mut problems = Vec::new();
        for choice in choices {
            let values = self.chosen(model, &choice.setting);
            if let Err(e) = choice.allows(&values) {
                let problem = match (choice.many, values.is_empty()) {
                    (true, true) => format!("Choose at least one of the {}", choice.title.to_lowercase()),
                    _ => e,
                };
                problems.push((problem, vec![choice.setting.clone()]));
                continue;
            }
            if let Some(within) = &choice.within {
                let among = self.chosen(model, within);
                if !among.is_empty() && values.iter().any(|v| !among.contains(v)) {
                    let problem = format!(
                        "The {} has to be one of the {}",
                        choice.title.to_lowercase(),
                        title(within).to_lowercase()
                    );
                    problems.push((problem, vec![choice.setting.clone(), within.clone()]));
                }
            }
            for option in choice.options.iter().filter(|o| values.contains(&o.id)) {
                if let Some((setting, value)) = option.needs()
                    && !self.chosen(model, setting).iter().any(|v| v == value)
                {
                    let problem = format!(
                        "{} as the {} needs {} among the {}",
                        option.title,
                        choice.title.to_lowercase(),
                        option_title(choices, setting, value),
                        title(setting).to_lowercase()
                    );
                    problems.push((problem, vec![choice.setting.clone(), setting.to_owned()]));
                }
            }
        }
        problems
    }

    /// Choose `values` for `setting`, as a change unless that is what the
    /// configuration says. A choice that must be within this one and no
    /// longer is moves to its first value, and back when what it was
    /// returns.
    pub fn set_choice(&mut self, model: &Model, setting: &str, values: Vec<String>) {
        if model.configured.choices.get(setting) == Some(&values) {
            self.choices.remove(setting);
        } else {
            self.choices.insert(setting.to_owned(), values.clone());
        }
        let inside: Vec<(String, bool)> = model
            .setup
            .facts
            .choices
            .iter()
            .filter(|c| c.within.as_deref() == Some(setting))
            .map(|c| (c.setting.clone(), c.many))
            .collect();
        for (dependent, many) in inside {
            let configured = model.configured.choices.get(&dependent).cloned().unwrap_or_default();
            if self.moved_choices.contains(&dependent) && configured.iter().all(|v| values.contains(v)) {
                self.moved_choices.remove(&dependent);
                self.choices.remove(&dependent);
                continue;
            }
            let now = self.chosen(model, &dependent);
            if now.iter().all(|v| values.contains(v)) {
                continue;
            }
            let kept: Vec<String> = if many {
                now.into_iter().filter(|v| values.contains(v)).collect()
            } else {
                values.first().cloned().into_iter().collect()
            };
            if !kept.is_empty() {
                self.moved_choices.insert(dependent.clone());
                self.set_choice(model, &dependent, kept);
            }
        }
    }

    pub fn pick(&mut self, model: &Model, setting: String, id: String, on: bool) {
        let Some(choice) = model.setup.facts.choices.iter().find(|c| c.setting == setting).cloned() else { return };
        if !choice.options.iter().any(|o| o.id == id) {
            return;
        }
        let values = if choice.many {
            let mut values = self.chosen(model, &setting);
            values.retain(|v| *v != id);
            if on {
                values.push(id);
            }
            let order = |v: &String| choice.options.iter().position(|o| o.id == *v).unwrap_or(usize::MAX);
            values.sort_by_key(order);
            values
        } else if on {
            vec![id]
        } else {
            return;
        };
        self.moved_choices.remove(&setting);
        self.set_choice(model, &setting, values);
    }

    pub fn undo_choice(&mut self, model: &Model, setting: &str) -> bool {
        let had = self.choices.contains_key(setting) || self.moved_choices.contains(setting);
        self.moved_choices.remove(setting);
        if let Some(configured) = model.configured.choices.get(setting).cloned() {
            self.set_choice(model, setting, configured);
        } else {
            self.choices.remove(setting);
        }
        had
    }

    pub fn revert_choices(&mut self) {
        self.choices.clear();
        self.moved_choices.clear();
    }

    // Summary, conversion to SystemChange / Operation, and diff preview.

    /// Plain-language rows for the Review sheet, grouped into Installing,
    /// Removing, and Desktops.
    pub fn entries(&self, model: &Model) -> Vec<ReviewEntry> {
        let main = model.setup.main_name().unwrap_or_else(|| "configuration.nix".into());
        let mut out = Vec::new();
        for (setting, ids) in &self.add_apps {
            for id in ids {
                let name = catalog_app_name(model, Some(setting), id);
                let needed_by = self.needed_by(model, setting, id);
                let detail = if needed_by.is_empty() {
                    format!("Added to {setting}")
                } else {
                    format!("Needed by {}", words(&needed_by))
                };
                out.push(ReviewEntry {
                    group: ReviewGroup::Installing,
                    title: name,
                    detail,
                    tag_label: "adding",
                    tag_role: Role::Accent,
                    undo: UndoItem::AddApp { setting: setting.clone(), id: id.clone() },
                });
            }
        }
        for program in &self.add_programs {
            let name = program_name(model, program);
            out.push(ReviewEntry {
                group: ReviewGroup::Installing,
                title: name,
                detail: format!("programs.{program}.enable in yukimi.nix"),
                tag_label: "adding",
                tag_role: Role::Accent,
                undo: UndoItem::AddProgram(program.clone()),
            });
        }
        for attr in &self.add_packages {
            out.push(ReviewEntry {
                group: ReviewGroup::Installing,
                title: attr.clone(),
                detail: "Added to yukimi.nix for everyone".to_owned(),
                tag_label: "adding",
                tag_role: Role::Accent,
                undo: UndoItem::AddPackage(attr.clone()),
            });
        }
        for (setting, ids) in &self.remove_apps {
            for id in ids {
                let name = catalog_app_name(model, Some(setting), id);
                out.push(ReviewEntry {
                    group: ReviewGroup::Removing,
                    title: name,
                    detail: format!("Removed from {setting}"),
                    tag_label: "removing",
                    tag_role: Role::Warning,
                    undo: UndoItem::RemoveApp { setting: setting.clone(), id: id.clone() },
                });
            }
        }
        for program in &self.remove_programs {
            let name = program_name(model, program);
            out.push(ReviewEntry {
                group: ReviewGroup::Removing,
                title: name,
                detail: format!("Removed programs.{program} from yukimi.nix"),
                tag_label: "removing",
                tag_role: Role::Warning,
                undo: UndoItem::RemoveProgram(program.clone()),
            });
        }
        for attr in &self.remove_packages {
            out.push(ReviewEntry {
                group: ReviewGroup::Removing,
                title: attr.clone(),
                detail: "Removed from yukimi.nix".to_owned(),
                tag_label: "removing",
                tag_role: Role::Warning,
                undo: UndoItem::RemovePackage(attr.clone()),
            });
        }
        for attr in &self.unlist_system {
            out.push(ReviewEntry {
                group: ReviewGroup::Removing,
                title: attr.clone(),
                detail: format!("Removed from environment.systemPackages in {main}"),
                tag_label: "removing",
                tag_role: Role::Warning,
                undo: UndoItem::UnlistSystem(attr.clone()),
            });
        }
        for (user, attr) in &self.unlist_user {
            out.push(ReviewEntry {
                group: ReviewGroup::Removing,
                title: attr.clone(),
                detail: format!("Removed from users.users.{user}.packages in {main}"),
                tag_label: "removing",
                tag_role: Role::Warning,
                undo: UndoItem::UnlistUser { user: user.clone(), attr: attr.clone() },
            });
        }
        for (setting, values) in self.choice_changes(model) {
            let Some(choice) = model.setup.facts.choices.iter().find(|c| c.setting == setting) else { continue };
            let detail = describe_choice_change(model, choice, &values);
            out.push(ReviewEntry {
                group: ReviewGroup::Desktops,
                title: choice.title.clone(),
                detail,
                tag_label: "changed",
                tag_role: Role::Accent,
                undo: UndoItem::Choice(setting),
            });
        }
        out
    }

    /// One-line summary for the persistent bottom Draft bar.
    pub fn bar_summary(&self, model: &Model) -> String {
        let entries = self.entries(model);
        if let [only] = entries.as_slice() {
            return match only.group {
                ReviewGroup::Installing => format!("Install {} for everyone", only.title),
                ReviewGroup::Removing => format!("Remove {} for everyone", only.title),
                ReviewGroup::Desktops => format!("{}: {}", only.title, only.detail),
            };
        }
        let mut parts = Vec::new();
        let adds: Vec<&str> =
            entries.iter().filter(|e| e.group == ReviewGroup::Installing).map(|e| e.title.as_str()).collect();
        if !adds.is_empty() {
            parts.push(match adds.as_slice() {
                [a] => format!("Install {a}"),
                [a, b] => format!("Install {a}, {b}"),
                many => format!("Install {} items", many.len()),
            });
        }
        let removes: Vec<&str> =
            entries.iter().filter(|e| e.group == ReviewGroup::Removing).map(|e| e.title.as_str()).collect();
        if !removes.is_empty() {
            parts.push(match removes.as_slice() {
                [a] => format!("Remove {a}"),
                [a, b] => format!("Remove {a}, {b}"),
                many => format!("Remove {} items", many.len()),
            });
        }
        let desktops: Vec<&str> =
            entries.iter().filter(|e| e.group == ReviewGroup::Desktops).map(|e| e.title.as_str()).collect();
        if !desktops.is_empty() {
            parts.push(desktops.join(", "));
        }
        parts.join(" · ")
    }

    /// Compile the draft into a single [`SystemChange`] for `yukimi-helper`
    /// and for [`preview_diff`].
    pub fn to_system_change(&self, model: &Model) -> SystemChange {
        let mut change = SystemChange::default();
        if !self.add_packages.is_empty() || !self.remove_packages.is_empty() {
            let mut packages: Vec<String> = model
                .configured
                .yukimi
                .packages
                .iter()
                .filter(|p| !self.remove_packages.contains(p.as_str()))
                .cloned()
                .collect();
            for attr in &self.add_packages {
                if !packages.contains(attr) {
                    packages.push(attr.clone());
                }
            }
            change.packages = Some(packages);
        }
        if !self.add_programs.is_empty() || !self.remove_programs.is_empty() {
            let mut programs: Vec<String> = model
                .configured
                .yukimi
                .programs
                .iter()
                .filter(|p| !self.remove_programs.contains(p.as_str()))
                .cloned()
                .collect();
            for program in &self.add_programs {
                if !programs.contains(program) {
                    programs.push(program.clone());
                }
            }
            change.programs = Some(programs);
        }
        let settings: BTreeSet<&String> = self.add_apps.keys().chain(self.remove_apps.keys()).collect();
        for setting in settings {
            let removing = self.remove_apps.get(setting);
            let mut ids: Vec<String> = model
                .configured
                .settings
                .get(setting)
                .into_iter()
                .flatten()
                .filter(|id| !removing.is_some_and(|set| set.contains(*id)))
                .cloned()
                .collect();
            if let Some(adding) = self.add_apps.get(setting) {
                for id in adding {
                    if !ids.contains(id) {
                        ids.push(id.clone());
                    }
                }
            }
            change.applications.push((setting.clone(), ids));
        }
        change.unlist_system = self.unlist_system.iter().cloned().collect();
        let mut by_user: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (user, attr) in &self.unlist_user {
            by_user.entry(user.clone()).or_default().push(attr.clone());
        }
        change.unlist_user = by_user.into_iter().collect();
        change.choices = self.choice_changes(model);
        change
    }

    /// Build the [`Operation`] that applies everything in this draft in a
    /// single helper transaction.
    pub fn to_operation(&self, model: &Model) -> Option<Operation> {
        let change = self.to_system_change(model);
        if change.is_empty() {
            return None;
        }
        let only_choices = change.packages.is_none()
            && change.programs.is_none()
            && change.applications.is_empty()
            && change.unlist_system.is_empty()
            && change.unlist_user.is_empty()
            && !change.choices.is_empty();
        if only_choices {
            let names: Vec<String> = change
                .choices
                .iter()
                .filter_map(|(setting, _)| model.setup.facts.choices.iter().find(|c| &c.setting == setting))
                .map(|c| format!("the {}", c.title.to_lowercase()))
                .collect();
            return Some(Operation::Choose { choices: change.choices, what: words(&names) });
        }
        let entries = self.entries(model);
        if let [only] = entries.as_slice()
            && change.choices.is_empty()
        {
            return Some(Operation::ChangeSystem {
                change,
                what: only.title.clone(),
                adding: only.group == ReviewGroup::Installing,
            });
        }
        Some(Operation::ApplyChanges { change, count: entries.len(), what: self.bar_summary(model) })
    }
}

fn remove_from_map_set(map: &mut BTreeMap<String, BTreeSet<String>>, key: &str, value: &str) -> bool {
    let Some(set) = map.get_mut(key) else { return false };
    let removed = set.remove(value);
    if set.is_empty() {
        map.remove(key);
    }
    removed
}

fn catalog_app_name(model: &Model, setting: Option<&str>, id: &str) -> String {
    model
        .catalog
        .iter()
        .find(|a| a.id == id && (setting.is_none() || a.setting.as_deref() == setting))
        .map_or_else(|| id.to_owned(), |a| a.name.clone())
}

fn program_name(model: &Model, program: &str) -> String {
    model
        .catalog
        .iter()
        .find(|a| a.program.as_deref() == Some(program))
        .map_or_else(|| program.to_owned(), |a| a.name.clone())
}

fn describe_choice_change(model: &Model, choice: &yukimi_system::setup::Choice, values: &[String]) -> String {
    let choices = &model.setup.facts.choices;
    let was = model.configured.choices.get(&choice.setting).cloned().unwrap_or_default();
    let name = |v: &String| option_title(choices, &choice.setting, v);
    if choice.many {
        let added: Vec<String> = values.iter().filter(|v| !was.contains(v)).map(name).collect();
        let removed: Vec<String> = was.iter().filter(|v| !values.contains(v)).map(name).collect();
        let mut parts = Vec::new();
        if !added.is_empty() {
            parts.push(format!("adding {}", words(&added)));
        }
        if !removed.is_empty() {
            parts.push(format!("removing {}", words(&removed)));
        }
        parts.join("; ")
    } else {
        let to = values.first().map(name).unwrap_or_default();
        let from = was.first().map(name).unwrap_or_default();
        format!("{to}, instead of {from}")
    }
}

// Lossless Nix configuration diff preview.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffLineKind {
    Context,
    Added,
    Removed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub old_line: Option<usize>,
    pub new_line: Option<usize>,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffHunk {
    pub header: String,
    pub lines: Vec<DiffLine>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileDiff {
    pub path: String,
    pub is_new: bool,
    pub added: usize,
    pub removed: usize,
    pub hunks: Vec<DiffHunk>,
    pub unified: String,
}

/// Compute the exact, lossless Nix configuration diff that `yukimi-helper`
/// will write for `change`, strictly read-only in memory.
///
/// When `sample_files` is `Some((main_text, yukimi_text))`, uses those
/// in-memory texts instead of reading from disk (for `--sample` and tests).
pub fn preview_diff(
    setup: &Setup,
    catalog: &[Application],
    change: &SystemChange,
    sample_files: Option<(String, Option<String>)>,
) -> Result<Vec<FileDiff>, String> {
    if change.is_empty() {
        return Ok(Vec::new());
    }
    let main_path = setup.main.as_ref().ok_or_else(|| {
        format!("Yukimi couldn't tell which file in {} is this computer's configuration", setup.dir.display())
    })?;
    let packages_path = setup.packages_file();
    let (main_before, yukimi_before) = match sample_files {
        Some(files) => files,
        None => {
            let main_before = std::fs::read_to_string(main_path).map_err(|e| unreadable(main_path, &e))?;
            let yukimi_before = match &packages_path {
                Some(path) if path.exists() => Some(std::fs::read_to_string(path).map_err(|e| unreadable(path, &e))?),
                _ => None,
            };
            (main_before, yukimi_before)
        }
    };

    let mut main_after = main_before.clone();
    let mut yukimi_after: Option<String> = None;

    if change.packages.is_some() || change.programs.is_some() {
        let previous = match &yukimi_before {
            Some(text) => packages::read(text).map_err(|e| e.to_string())?,
            None => Choices::default(),
        };
        let requested = Choices {
            packages: change.packages.clone().unwrap_or_else(|| previous.packages.clone()),
            programs: change.programs.clone().unwrap_or_else(|| previous.programs.clone()),
        };
        catalog::validate_standalone(catalog, &previous, &requested)?;
        yukimi_after = Some(packages::render(&requested).map_err(|e| e.to_string())?);
        main_after = packages::import_into(&main_after).map_err(|e| e.to_string())?;
    }

    for (setting, list) in &change.applications {
        let path: Vec<&str> = setting.split('.').collect();
        let previous = edit::string_list(&main_after, &path).map_err(|e| e.to_string())?.unwrap_or_default();
        catalog::validate_selection(catalog, setting, &previous, list)?;
        main_after = edit::set_string_list(&main_after, &path, list).map_err(|e| e.to_string())?;
    }

    for (setting, values) in &change.choices {
        let choice = setup
            .facts
            .choices
            .iter()
            .find(|c| &c.setting == setting)
            .ok_or_else(|| format!("{setting} isn't a choice this system offers"))?;
        main_after = choice.write_into(&main_after, values).map_err(|e| e.to_string())?;
    }

    for attr in &change.unlist_system {
        main_after = edit::remove_package(&main_after, &["environment", "systemPackages"], attr)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("{attr} isn't in environment.systemPackages in the configuration"))?;
    }

    for (user, attrs) in &change.unlist_user {
        for attr in attrs {
            main_after = edit::remove_package(&main_after, &["users", "users", user, "packages"], attr)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("{attr} isn't in users.users.{user}.packages in the configuration"))?;
        }
    }

    let mut diffs = Vec::new();
    if main_after != main_before {
        diffs.push(diff_file(&main_path.display().to_string(), false, &main_before, &main_after));
    }
    if let Some(after) = yukimi_after
        && yukimi_before.as_deref() != Some(after.as_str())
    {
        let path = packages_path.map(|p| p.display().to_string()).unwrap_or_else(|| packages::FILE.to_owned());
        diffs.push(diff_file(&path, yukimi_before.is_none(), yukimi_before.as_deref().unwrap_or(""), &after));
    }
    Ok(diffs)
}

/// Join multiple file diffs into a single unified diff string for copying.
pub fn unified_text(files: &[FileDiff]) -> String {
    files.iter().map(|f| f.unified.as_str()).collect::<Vec<_>>().join("\n")
}

const CONTEXT_LINES: usize = 3;
/// Cap the LCS DP matrix so pathological multi-thousand-line rewrites stay fast.
const MAX_LCS_CELLS: usize = 2_000_000;

fn diff_file(path: &str, is_new: bool, before: &str, after: &str) -> FileDiff {
    let old_lines: Vec<&str> = before.lines().collect();
    let new_lines: Vec<&str> = after.lines().collect();
    let ops = line_diff(&old_lines, &new_lines);
    let added = ops.iter().filter(|l| l.kind == DiffLineKind::Added).count();
    let removed = ops.iter().filter(|l| l.kind == DiffLineKind::Removed).count();
    let hunks = build_hunks(&ops, CONTEXT_LINES);

    let mut unified = String::new();
    if is_new {
        unified.push_str("--- /dev/null\n");
    } else {
        unified.push_str(&format!("--- a/{path}\n"));
    }
    unified.push_str(&format!("+++ b/{path}\n"));
    for hunk in &hunks {
        unified.push_str(&hunk.header);
        unified.push('\n');
        for line in &hunk.lines {
            let prefix = match line.kind {
                DiffLineKind::Context => ' ',
                DiffLineKind::Added => '+',
                DiffLineKind::Removed => '-',
            };
            unified.push(prefix);
            unified.push_str(&line.text);
            unified.push('\n');
        }
    }
    FileDiff { path: path.to_owned(), is_new, added, removed, hunks, unified }
}

fn line_diff(old: &[&str], new: &[&str]) -> Vec<DiffLine> {
    let prefix = old.iter().zip(new.iter()).take_while(|(a, b)| a == b).count();
    let old_rem = old.len() - prefix;
    let new_rem = new.len() - prefix;
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take(old_rem.min(new_rem))
        .take_while(|(a, b)| a == b)
        .count();

    let mut out = Vec::with_capacity(old.len().max(new.len()) + 16);
    for (i, line) in old.iter().enumerate().take(prefix) {
        out.push(DiffLine {
            kind: DiffLineKind::Context,
            old_line: Some(i + 1),
            new_line: Some(i + 1),
            text: (*line).to_owned(),
        });
    }

    let old_mid = &old[prefix..old.len() - suffix];
    let new_mid = &new[prefix..new.len() - suffix];
    if old_mid.len().saturating_mul(new_mid.len()) <= MAX_LCS_CELLS {
        let (m, n) = (old_mid.len(), new_mid.len());
        let width = n + 1;
        let mut dp = vec![0u32; (m + 1) * width];
        for i in (0..m).rev() {
            for j in (0..n).rev() {
                dp[i * width + j] = if old_mid[i] == new_mid[j] {
                    dp[(i + 1) * width + (j + 1)] + 1
                } else {
                    dp[(i + 1) * width + j].max(dp[i * width + (j + 1)])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < m && j < n {
            if old_mid[i] == new_mid[j] {
                out.push(DiffLine {
                    kind: DiffLineKind::Context,
                    old_line: Some(prefix + i + 1),
                    new_line: Some(prefix + j + 1),
                    text: old_mid[i].to_owned(),
                });
                i += 1;
                j += 1;
            } else if dp[(i + 1) * width + j] >= dp[i * width + (j + 1)] {
                out.push(DiffLine {
                    kind: DiffLineKind::Removed,
                    old_line: Some(prefix + i + 1),
                    new_line: None,
                    text: old_mid[i].to_owned(),
                });
                i += 1;
            } else {
                out.push(DiffLine {
                    kind: DiffLineKind::Added,
                    old_line: None,
                    new_line: Some(prefix + j + 1),
                    text: new_mid[j].to_owned(),
                });
                j += 1;
            }
        }
        while i < m {
            out.push(DiffLine {
                kind: DiffLineKind::Removed,
                old_line: Some(prefix + i + 1),
                new_line: None,
                text: old_mid[i].to_owned(),
            });
            i += 1;
        }
        while j < n {
            out.push(DiffLine {
                kind: DiffLineKind::Added,
                old_line: None,
                new_line: Some(prefix + j + 1),
                text: new_mid[j].to_owned(),
            });
            j += 1;
        }
    } else {
        for (i, line) in old_mid.iter().enumerate() {
            out.push(DiffLine {
                kind: DiffLineKind::Removed,
                old_line: Some(prefix + i + 1),
                new_line: None,
                text: (*line).to_owned(),
            });
        }
        for (j, line) in new_mid.iter().enumerate() {
            out.push(DiffLine {
                kind: DiffLineKind::Added,
                old_line: None,
                new_line: Some(prefix + j + 1),
                text: (*line).to_owned(),
            });
        }
    }

    let old_tail = old.len() - suffix;
    let new_tail = new.len() - suffix;
    for k in 0..suffix {
        out.push(DiffLine {
            kind: DiffLineKind::Context,
            old_line: Some(old_tail + k + 1),
            new_line: Some(new_tail + k + 1),
            text: old[old_tail + k].to_owned(),
        });
    }
    out
}

fn build_hunks(lines: &[DiffLine], context: usize) -> Vec<DiffHunk> {
    let changed: Vec<usize> =
        lines.iter().enumerate().filter_map(|(i, l)| (l.kind != DiffLineKind::Context).then_some(i)).collect();
    if changed.is_empty() {
        return Vec::new();
    }
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for idx in changed {
        let start = idx.saturating_sub(context);
        let end = (idx + context + 1).min(lines.len());
        match ranges.last_mut() {
            Some((_, prev_end)) if start <= *prev_end => *prev_end = (*prev_end).max(end),
            _ => ranges.push((start, end)),
        }
    }
    ranges
        .into_iter()
        .map(|(start, end)| {
            let slice = &lines[start..end];
            let old_count = slice.iter().filter(|l| l.old_line.is_some()).count();
            let new_count = slice.iter().filter(|l| l.new_line.is_some()).count();
            let old_start = slice.iter().find_map(|l| l.old_line).unwrap_or(0);
            let new_start = slice.iter().find_map(|l| l.new_line).unwrap_or(0);
            let header = format!("@@ -{old_start},{old_count} +{new_start},{new_count} @@");
            DiffHunk { header, lines: slice.to_vec() }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staging_and_removing_cancel_each_other_out() {
        let model = crate::fixture::model();
        let mut draft = Draft::default();
        assert!(draft.is_empty(&model));

        // Add then remove a new package -> empty again.
        assert!(draft.stage_package(&model, "htop"));
        assert_eq!(draft.count(&model), 1);
        assert_eq!(draft.package_state(&model, "htop", &model.system_names()), PendingState::Adding);
        assert!(draft.stage_removal(&model, &Removal::Package("htop".into())));
        assert!(draft.is_empty(&model));

        // Remove then re-add an existing yukimi.nix package -> empty again.
        assert!(draft.stage_removal(&model, &Removal::Package("ripgrep".into())));
        assert_eq!(draft.package_state(&model, "ripgrep", &model.system_names()), PendingState::Removing);
        assert!(draft.stage_package(&model, "ripgrep"));
        assert!(draft.is_empty(&model));

        // Unlist then re-add an environment.systemPackages entry -> empty again.
        assert!(draft.stage_removal(&model, &Removal::Listed { attr: "wget".into(), user: None }));
        assert_eq!(draft.package_state(&model, "wget", &model.system_names()), PendingState::Removing);
        assert!(draft.stage_package(&model, "wget"));
        assert!(draft.is_empty(&model));
    }

    #[test]
    fn mixed_batch_produces_one_combined_operation_and_lossless_diff() {
        let model = crate::fixture::model();
        let mut draft = Draft::default();
        assert!(draft.stage_package(&model, "gimp2"));
        assert!(draft.stage_removal(&model, &Removal::Package("ripgrep".into())));
        assert!(draft.stage_removal(&model, &Removal::Listed { attr: "wget".into(), user: None }));
        draft.pick(&model, "calamares.loginScreen".into(), "aizome".into(), true);

        assert_eq!(draft.count(&model), 4);
        let op = draft.to_operation(&model).expect("operation");
        assert!(matches!(op, Operation::ApplyChanges { count: 4, .. }));
        assert_eq!(
            op.helper_args(None),
            [
                "change",
                "--packages",
                "gimp,inkscape,gimp2",
                "--unlist-system",
                "wget",
                "--choose",
                "calamares.loginScreen=aizome",
                "--mode",
                "auto"
            ]
        );

        let change = draft.to_system_change(&model);
        let files = preview_diff(&model.setup, &model.catalog, &change, Some(crate::fixture::sample_files_for(&model)))
            .expect("diff preview");
        assert_eq!(files.len(), 2, "{files:?}");
        let main = &files[0];
        assert!(main.path.ends_with("configuration.nix"));
        assert!(!main.is_new);
        assert!(
            main.unified.contains("-\t") || main.unified.contains("-  calamares.loginScreen = \"auto\";"),
            "{}",
            main.unified
        );
        assert!(main.unified.contains("+  calamares.loginScreen = \"aizome\";"), "{}", main.unified);
        assert!(main.unified.contains("-    wget"), "{}", main.unified);
        let yukimi = &files[1];
        assert!(yukimi.path.ends_with("yukimi.nix"));
        assert!(!yukimi.is_new);
        assert!(yukimi.unified.contains("+    \"gimp2\""), "{}", yukimi.unified);
        assert!(yukimi.unified.contains("-    \"ripgrep\""), "{}", yukimi.unified);
    }

    #[test]
    fn preview_diff_handles_new_yukimi_file_and_minimal_config() {
        let mut model = crate::fixture::model();
        model.configured.yukimi = Choices::default();
        let mut draft = Draft::default();
        assert!(draft.stage_package(&model, "htop"));
        let change = draft.to_system_change(&model);
        let files = preview_diff(&model.setup, &model.catalog, &change, Some(("{ ... }: { }\n".into(), None)))
            .expect("diff on minimal config");
        assert_eq!(files.len(), 2);
        assert!(files[0].unified.contains("./yukimi.nix"), "{}", files[0].unified);
        assert!(files[1].is_new);
        assert!(files[1].unified.contains("--- /dev/null"), "{}", files[1].unified);
        assert!(files[1].unified.contains("+    \"htop\""), "{}", files[1].unified);
    }

    #[test]
    fn preview_diff_surfaces_uneditable_configuration_errors() {
        let model = crate::fixture::model();
        let mut draft = Draft::default();
        draft.pick(&model, "calamares.loginScreen".into(), "aizome".into(), true);
        let change = draft.to_system_change(&model);
        let err = preview_diff(
            &model.setup,
            &model.catalog,
            &change,
            Some(("{ ... }: { calamares.loginScreen = if true then \"auto\" else \"gdm\"; }\n".into(), None)),
        )
        .unwrap_err();
        assert!(!err.is_empty());
    }

    const APPS: &str = "calamares.applications";

    /// The fixture with a system catalog where Rustup and Zig bring Build
    /// tools in, as Sekka's Rustup does.
    fn with_requirements() -> Model {
        let mut model = crate::fixture::model();
        let app = |id: &str, requires: &[&str]| Application {
            id: id.into(),
            name: id.into(),
            description: String::new(),
            category: "Development".into(),
            packages: Vec::new(),
            program: None,
            needs: None,
            unfree: false,
            requires: requires.iter().map(|r| (*r).to_owned()).collect(),
            unavailable: None,
            setting: Some(APPS.into()),
        };
        model.catalog.extend([app("build-tools", &[]), app("rustup", &["build-tools"]), app("zig", &["build-tools"])]);
        model
    }

    fn catalog_app(model: &Model, id: &str) -> Application {
        model.catalog.iter().find(|a| a.setting.as_deref() == Some(APPS) && a.id == id).cloned().unwrap()
    }

    fn adding(draft: &Draft) -> Vec<&str> {
        draft.add_apps.get(APPS).into_iter().flatten().map(String::as_str).collect()
    }

    #[test]
    fn undoing_an_app_takes_back_only_the_requirements_it_brought() {
        let model = with_requirements();
        let (rustup, zig) = (catalog_app(&model, "rustup"), catalog_app(&model, "zig"));
        let mut draft = Draft::default();
        // Brought in, said so, and taken back with it.
        assert!(draft.stage_app(&model, &rustup));
        assert_eq!(adding(&draft), ["build-tools", "rustup"]);
        let entries = draft.entries(&model);
        assert!(entries.iter().any(|e| e.title == "build-tools" && e.detail == "Needed by rustup"), "{entries:?}");
        assert!(draft.unstage_app(&model, &rustup));
        assert!(draft.is_empty(&model), "{draft:?}");
        // Staged on its own first, it stays.
        assert!(draft.stage_app(&model, &catalog_app(&model, "build-tools")));
        assert!(draft.stage_app(&model, &rustup));
        assert!(draft.unstage_app(&model, &rustup));
        assert_eq!(adding(&draft), ["build-tools"]);
        draft.clear();
        // Brought in by two, it stays until neither is staged.
        assert!(draft.stage_app(&model, &rustup));
        assert!(draft.stage_app(&model, &zig));
        assert!(draft.unstage_app(&model, &rustup));
        assert_eq!(adding(&draft), ["build-tools", "zig"]);
        assert!(draft.undo(&model, &UndoItem::AddApp { setting: APPS.into(), id: "zig".into() }));
        assert!(draft.is_empty(&model), "{draft:?}");
    }

    #[test]
    fn undoing_a_requirement_undoes_what_needs_it() {
        let mut model = with_requirements();
        let rustup = catalog_app(&model, "rustup");
        let mut draft = Draft::default();
        // From its row in Review.
        assert!(draft.stage_app(&model, &rustup));
        assert!(draft.undo(&model, &UndoItem::AddApp { setting: APPS.into(), id: "build-tools".into() }));
        assert!(draft.is_empty(&model), "{draft:?}");
        // From its card.
        assert!(draft.stage_app(&model, &rustup));
        assert!(draft.unstage_app(&model, &catalog_app(&model, "build-tools")));
        assert!(draft.is_empty(&model), "{draft:?}");
        // Removing it once installed takes back what was to need it.
        model.configured.settings.insert(APPS.into(), vec!["build-tools".into()]);
        assert!(draft.stage_app(&model, &rustup));
        assert_eq!(adding(&draft), ["rustup"]);
        let removal = Removal::App { setting: APPS.into(), id: "build-tools".into(), name: "Build tools".into() };
        assert!(draft.stage_removal(&model, &removal));
        assert!(adding(&draft).is_empty(), "{draft:?}");
        assert_eq!(draft.count(&model), 1);
    }

    #[test]
    fn choice_problems_already_in_the_configuration_hold_back_only_changes_to_those_choices() {
        let mut model = crate::fixture::model();
        // An older install names Tatami by the name the system still takes.
        for setting in ["calamares.desktops", "calamares.defaultDesktop"] {
            model.configured.choices.insert(setting.into(), vec!["omarchy".into()]);
        }
        let mut draft = Draft::default();
        assert_eq!(draft.choice_problems(&model).len(), 2, "{:?}", draft.choice_problems(&model));
        assert!(draft.stage_package(&model, "htop"));
        assert_eq!(draft.blocking_choice_problems(&model), Vec::<String>::new());
        // Nor another choice.
        draft.pick(&model, "calamares.loginScreen".into(), "gdm".into(), true);
        assert_eq!(draft.blocking_choice_problems(&model), Vec::<String>::new());
        // Changing one of those choices has to leave it right.
        draft.pick(&model, "calamares.defaultDesktop".into(), "aizome".into(), true);
        let problems = draft.blocking_choice_problems(&model);
        assert_eq!(problems, ["The default desktop has to be one of the desktops"], "{problems:?}");
    }
}
