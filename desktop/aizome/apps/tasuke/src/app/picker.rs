//! Composer picker state. Only installed models and cached account data belong
//! here. Opening or filtering the picker must never start a provider probe.
#[cfg(feature = "live")]
use super::Backend;
use super::{Chip, CloudModelRef, CloudProvider, ConvId, Cx, Install, ModelId, ModelState, Models, Msg, Page, Tasuke};
use std::collections::HashSet;

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelChoice {
    Local(ModelId),
    Cloud(CloudModelRef),
}

impl ModelChoice {
    pub fn provider(&self) -> Option<CloudProvider> {
        match self {
            Self::Local(_) => None,
            Self::Cloud(r) => Some(r.provider),
        }
    }

    fn id(&self) -> &str {
        match self {
            Self::Local(id) => id.as_str(),
            Self::Cloud(r) => &r.id,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PickerAction {
    Choose(ModelChoice),
    Connect(CloudProvider),
    Downloads,
}

#[derive(Clone, Debug)]
pub struct PickerRow {
    pub group: &'static str,
    pub name: String,
    pub action: PickerAction,
}

#[derive(Default)]
pub struct ModelPicker {
    pub query: String,
    pub highlighted: usize,
    pub hovered: Option<usize>,
    pub error: Option<String>,
}

pub enum ComposerPanel {
    Models(ModelPicker),
    Machines(ConvId),
    Permissions(ConvId),
}

impl Models {
    pub fn current_choice(&self) -> Option<ModelChoice> {
        self.cloud.clone().map(ModelChoice::Cloud).or_else(|| self.in_use.clone().map(ModelChoice::Local))
    }

    pub(crate) fn choice_label(&self, choice: &ModelChoice) -> String {
        let name = self.choice_name(choice);
        let provider = match choice.provider() {
            None => "Local",
            Some(CloudProvider::Google) => "Antigravity",
            Some(p) => p.company(),
        };
        if name.starts_with(provider) { name } else { format!("{provider} · {name}") }
    }

    fn choice_name(&self, choice: &ModelChoice) -> String {
        match choice {
            ModelChoice::Local(id) => self.catalog.get(id).map(|e| e.name.clone()).unwrap_or_else(|| id.0.clone()),
            ModelChoice::Cloud(r) => self.cloud_name(r),
        }
    }

    pub(crate) fn picker_rows(&self, query: &str) -> Vec<PickerRow> {
        let query = query.trim().to_lowercase();
        let mut rows = Vec::new();
        let mut seen = HashSet::new();
        let mut add = |group, choice: ModelChoice| {
            if !seen.insert(choice.clone()) {
                return;
            }
            let name = self.choice_name(&choice);
            let family = choice.provider().map_or("local", |p| p.family());
            let search = format!("{group} {family} {name} {}", choice.id()).to_lowercase();
            if query.split_whitespace().all(|word| search.contains(word)) {
                rows.push(PickerRow { group, name, action: PickerAction::Choose(choice) });
            }
        };
        let mut local: Vec<_> = self.installs.keys().filter(|id| self.install(id) == Install::Installed).collect();
        local.sort();
        let empty = local.is_empty();
        for id in local {
            add("On this computer", ModelChoice::Local(id.clone()));
        }
        let mut connections = Vec::new();
        for p in CloudProvider::ALL {
            let group = if p.uses_acp() { "Google Antigravity · ACP" } else { p.company() };
            if !self.account(p).connected() {
                if format!("{group} {} connect", p.family()).to_lowercase().contains(&query) {
                    connections.push(PickerRow {
                        group: "Accounts",
                        name: format!("Connect {group}…"),
                        action: PickerAction::Connect(p),
                    });
                }
                continue;
            }
            let mut cloud = |id: &str| add(group, ModelChoice::Cloud(CloudModelRef { provider: p, id: id.into() }));
            for model in self.catalog.cloud.iter().filter(|m| m.provider == p) {
                cloud(&model.id);
            }
            match p {
                CloudProvider::OpenAi => {
                    for m in &self.openai_models {
                        cloud(&m.id);
                    }
                }
                CloudProvider::Google => {
                    cloud(tasuke_models::acp::DEFAULT_MODEL_ID);
                    for m in &self.google_models {
                        cloud(&m.id);
                    }
                }
                CloudProvider::Anthropic => {}
            }
        }
        if empty && "local on this computer downloads".contains(&query) {
            rows.insert(
                0,
                PickerRow {
                    group: "On this computer",
                    name: "Browse downloads…".into(),
                    action: PickerAction::Downloads,
                },
            );
        }
        // Promote available choices only. A stale MRU must not resurrect a
        // removed model or an account that has since signed out.
        if query.is_empty() {
            for choice in self.recent_models.iter().rev() {
                if let Some(i) = rows.iter().position(|r| matches!(&r.action, PickerAction::Choose(c) if c == choice)) {
                    let mut row = rows.remove(i);
                    row.group = "Recently used";
                    rows.insert(0, row);
                }
            }
        }
        rows.extend(connections);
        rows
    }
}

impl Tasuke {
    pub(super) fn close_composer_panel(&mut self, cx: &mut Cx<Msg>) {
        self.composer_panel = None;
        self.composer_menu = None;
        cx.focus("composer");
    }

    pub(super) fn pick_model(&mut self, action: PickerAction, cx: &mut Cx<Msg>) {
        let Some(ComposerPanel::Models(picker)) = &self.composer_panel else { return };
        if !self.models.picker_rows(&picker.query).iter().any(|r| r.action == action) {
            return;
        }
        match action {
            PickerAction::Connect(provider) => {
                self.composer_panel = None;
                self.open_connect(provider, None, cx);
            }
            PickerAction::Downloads => {
                self.handle(Msg::BrowseModels(Some(tasuke_models::Role::Assistant)), cx);
                self.handle(Msg::Show(Page::Models), cx);
            }
            PickerAction::Choose(choice) => {
                if self.models.current_choice().as_ref() != Some(&choice) {
                    self.select_model(choice);
                    if let Some(error) = &self.models.problem {
                        if let Some(ComposerPanel::Models(panel)) = &mut self.composer_panel {
                            panel.error = Some(error.clone());
                        }
                        return;
                    }
                }
                self.close_composer_panel(cx);
            }
        }
    }

    pub(super) fn select_model(&mut self, choice: ModelChoice) {
        let mut recent = self.models.recent_models.clone();
        recent.retain(|m| m != &choice);
        recent.insert(0, choice.clone());
        recent.truncate(4);
        #[cfg(feature = "live")]
        if let Backend::Live(env) = &self.backend
            && let Err(e) = crate::live::save_model(env, &choice, &recent)
        {
            self.models.problem = Some(e);
            return;
        }
        if self.models.current_choice().as_ref() != Some(&choice) {
            self.speed = None;
        }
        let name = self.models.choice_name(&choice);
        let state = match choice {
            ModelChoice::Local(id) => {
                self.models.in_use = Some(id);
                self.models.cloud = None;
                ModelState::Asleep
            }
            ModelChoice::Cloud(r) => {
                let p = r.provider;
                self.models.in_use = None;
                self.models.cloud = Some(r);
                if self.models.account(p).connected() { ModelState::Cloud(p) } else { ModelState::NoAccount(p) }
            }
        };
        self.chip = Chip { name, state };
        self.models.recent_models = recent;
        self.models.problem = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{Account, CloudModelInfo};

    #[test]
    fn recent_choices_are_distinct_bounded_and_available() {
        let mut app = Tasuke::fixture("home").unwrap();
        for id in ["one", "two", "three", "four", "five", "two"] {
            let id = ModelId::new(id);
            app.models.installs.insert(id.clone(), Install::Installed);
            app.use_model(id);
        }
        assert_eq!(
            app.models.recent_models.iter().map(ModelChoice::id).collect::<Vec<_>>(),
            ["two", "five", "four", "three"]
        );
        app.models.installs.remove(&ModelId::new("four"));
        let rows = app.models.picker_rows("");
        let recent: Vec<_> = rows.iter().filter(|r| r.group == "Recently used").map(|r| r.name.as_str()).collect();
        assert_eq!(recent, ["two", "five", "three"]);
        assert_eq!(rows.iter().filter(|r| r.name == "two").count(), 1);
        assert!(!rows.iter().any(|r| r.name == "four"));
    }

    #[test]
    fn cached_and_catalog_models_are_deduplicated_and_sign_out_hides_recent_choices() {
        let mut app = Tasuke::fixture("home").unwrap();
        let p = CloudProvider::OpenAi;
        let r = app.models.best_cloud(p).unwrap();
        app.models.set_account(p, Account::Connected { hint: "fixture".into(), from_env: false });
        app.models.openai_models.push(CloudModelInfo { id: r.id.clone(), name: "Duplicate".into(), context: None });
        app.use_cloud(r.clone());
        let count = |models: &Models| {
            models
                .picker_rows("")
                .iter()
                .filter(|row| matches!(&row.action, PickerAction::Choose(ModelChoice::Cloud(c)) if c == &r))
                .count()
        };
        assert_eq!(count(&app.models), 1);
        app.models.set_account(p, Account::Absent);
        assert_eq!(count(&app.models), 0);
    }
}
