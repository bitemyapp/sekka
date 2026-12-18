//! Composer picker state. Only installed models and cached account data belong
//! here. Opening or filtering the picker must never start a provider probe.
use std::collections::HashSet;

use tasuke_models::ThinkingEffort;
use tasuke_models::tools_config::anthropic_supports_2026_tools;

#[cfg(feature = "live")]
use super::Backend;
use super::{Chip, CloudModelRef, CloudProvider, ConvId, Cx, Install, ModelId, ModelState, Models, Msg, Page, Tasuke};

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PickerProvider {
    Local,
    OpenAi,
    Anthropic,
    Google,
}

impl PickerProvider {
    pub const ALL: [PickerProvider; 4] = [Self::Local, Self::OpenAi, Self::Anthropic, Self::Google];

    pub fn from_cloud(provider: Option<CloudProvider>) -> Self {
        match provider {
            None => Self::Local,
            Some(CloudProvider::OpenAi) => Self::OpenAi,
            Some(CloudProvider::Anthropic) => Self::Anthropic,
            Some(CloudProvider::Google) => Self::Google,
        }
    }

    pub fn cloud(self) -> Option<CloudProvider> {
        match self {
            Self::Local => None,
            Self::OpenAi => Some(CloudProvider::OpenAi),
            Self::Anthropic => Some(CloudProvider::Anthropic),
            Self::Google => Some(CloudProvider::Google),
        }
    }

    pub fn id_slug(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::OpenAi => "openai",
            Self::Anthropic => "anthropic",
            Self::Google => "google",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Local => "On this computer",
            Self::OpenAi => "OpenAI",
            Self::Anthropic => "Anthropic",
            Self::Google => "Google Antigravity",
        }
    }
}

/// Split an Antigravity ACP effort suffix (`-low`, `-medium`, `-high`, `-xhigh`).
pub fn split_effort_suffix(id: &str) -> (&str, Option<ThinkingEffort>) {
    for (suffix, effort) in [
        ("-xhigh", ThinkingEffort::XHigh),
        ("-high", ThinkingEffort::High),
        ("-medium", ThinkingEffort::Medium),
        ("-low", ThinkingEffort::Low),
    ] {
        if let Some(base) = id.strip_suffix(suffix)
            && !base.is_empty()
        {
            return (base, Some(effort));
        }
    }
    (id, None)
}

/// Strip a trailing effort parenthetical such as `" (High)"` from a display name.
pub fn strip_effort_label(name: &str) -> &str {
    let trimmed = name.trim_end();
    for suffix in [" (XHigh)", " (High)", " (Medium)", " (Low)", " (xhigh)", " (high)", " (medium)", " (low)"] {
        if let Some(base) = trimmed.strip_suffix(suffix) {
            return base;
        }
    }
    trimmed
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PickerAction {
    Choose(ModelChoice),
    Connect(CloudProvider),
    Downloads,
}

#[derive(Clone, Debug)]
pub struct PickerRow {
    pub provider: PickerProvider,
    pub name: String,
    pub action: PickerAction,
}

pub struct ModelPicker {
    pub provider: PickerProvider,
    pub query: String,
    pub highlighted: usize,
    pub hovered: Option<usize>,
    pub error: Option<String>,
}

impl Default for ModelPicker {
    fn default() -> Self {
        Self {
            provider: PickerProvider::Local,
            query: String::new(),
            highlighted: 0,
            hovered: None,
            error: None,
        }
    }
}

impl ModelPicker {
    pub fn for_current(current: Option<&ModelChoice>) -> Self {
        Self { provider: PickerProvider::from_cloud(current.and_then(ModelChoice::provider)), ..Self::default() }
    }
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

    pub(crate) fn choice_name(&self, choice: &ModelChoice) -> String {
        match choice {
            ModelChoice::Local(id) => self.catalog.get(id).map(|e| e.name.clone()).unwrap_or_else(|| id.0.clone()),
            ModelChoice::Cloud(r) => self.cloud_name(r),
        }
    }

    /// Sorted `(effort, full_model_id)` variants exposed by Google Antigravity
    /// sharing `base_id`.
    pub fn google_variants_for(&self, base_id: &str) -> Vec<(ThinkingEffort, String)> {
        let mut found: Vec<(ThinkingEffort, String)> = Vec::new();
        for m in &self.google_models {
            let (base, eff) = split_effort_suffix(&m.id);
            if base == base_id
                && let Some(e) = eff
                && !found.iter().any(|(existing, _)| *existing == e)
            {
                found.push((e, m.id.clone()));
            }
        }
        found.sort_by_key(|(e, _)| *e);
        found
    }

    /// True if `candidate` corresponds to the currently active model (accounting
    /// for grouped Google Antigravity effort variants).
    pub(crate) fn is_row_selected(&self, current: Option<&ModelChoice>, candidate: &ModelChoice) -> bool {
        let Some(cur) = current else { return false };
        if cur == candidate {
            return true;
        }
        if let (ModelChoice::Cloud(a), ModelChoice::Cloud(b)) = (cur, candidate)
            && a.provider == CloudProvider::Google
            && b.provider == CloudProvider::Google
        {
            let (ba, ea) = split_effort_suffix(&a.id);
            let (bb, eb) = split_effort_suffix(&b.id);
            return ba == bb && ea.is_some() && eb.is_some() && self.google_variants_for(ba).len() >= 2;
        }
        false
    }

    /// Supported thinking / reasoning effort choices for `choice`, in display order.
    pub fn thinking_options(&self, choice: &ModelChoice) -> Vec<(ThinkingEffort, &'static str)> {
        match choice {
            ModelChoice::Local(_) => vec![(ThinkingEffort::Off, "Off"), (ThinkingEffort::High, "On")],
            ModelChoice::Cloud(r) => match r.provider {
                CloudProvider::OpenAi => vec![
                    (ThinkingEffort::Low, "Low"),
                    (ThinkingEffort::Medium, "Medium"),
                    (ThinkingEffort::High, "High"),
                    (ThinkingEffort::XHigh, "XHigh"),
                ],
                CloudProvider::Anthropic => {
                    if anthropic_supports_2026_tools(&r.id) {
                        vec![
                            (ThinkingEffort::Low, "Low"),
                            (ThinkingEffort::Medium, "Medium"),
                            (ThinkingEffort::High, "High"),
                            (ThinkingEffort::XHigh, "Max"),
                        ]
                    } else {
                        Vec::new()
                    }
                }
                CloudProvider::Google => {
                    let (base, eff) = split_effort_suffix(&r.id);
                    let variants = self.google_variants_for(base);
                    if variants.len() >= 2 {
                        variants.into_iter().map(|(e, _)| (e, e.label())).collect()
                    } else if let Some(e) = eff {
                        vec![(e, e.label())]
                    } else {
                        Vec::new()
                    }
                }
            },
        }
    }

    /// Active thinking / reasoning level for `choice` (`None` when fixed by model).
    pub fn effective_effort(&self, choice: &ModelChoice) -> Option<ThinkingEffort> {
        match choice {
            ModelChoice::Local(_) => Some(if self.effort == Some(ThinkingEffort::Off) {
                ThinkingEffort::Off
            } else {
                ThinkingEffort::High
            }),
            ModelChoice::Cloud(r) => match r.provider {
                CloudProvider::OpenAi => Some(match self.effort {
                    Some(ThinkingEffort::Off) | None => ThinkingEffort::Medium,
                    Some(e) => e,
                }),
                CloudProvider::Anthropic => {
                    if anthropic_supports_2026_tools(&r.id) {
                        Some(match self.effort {
                            Some(ThinkingEffort::Off) | None => ThinkingEffort::High,
                            Some(e) => e,
                        })
                    } else {
                        None
                    }
                }
                CloudProvider::Google => split_effort_suffix(&r.id).1,
            },
        }
    }

    fn preferred_google_variant(&self, base_id: &str, variants: &[(ThinkingEffort, String)]) -> String {
        if let Some(ModelChoice::Cloud(cur)) = self.current_choice()
            && cur.provider == CloudProvider::Google
            && split_effort_suffix(&cur.id).0 == base_id
            && variants.iter().any(|(_, id)| id == &cur.id)
        {
            return cur.id;
        }
        if let Some(pref) = self.effort
            && let Some((_, id)) = variants.iter().find(|(e, _)| *e == pref)
        {
            return id.clone();
        }
        for fallback in [ThinkingEffort::High, ThinkingEffort::Medium, ThinkingEffort::Low, ThinkingEffort::XHigh] {
            if let Some((_, id)) = variants.iter().find(|(e, _)| *e == fallback) {
                return id.clone();
            }
        }
        variants[0].1.clone()
    }

    fn append_provider_rows(&self, provider: PickerProvider, query: &str, out: &mut Vec<PickerRow>) {
        let mut seen = HashSet::new();
        let mut push_choice = |group: &'static str, pp: PickerProvider, choice: ModelChoice, display: Option<String>| {
            if !seen.insert(choice.clone()) {
                return;
            }
            let name = display.unwrap_or_else(|| self.choice_name(&choice));
            let family = match pp {
                PickerProvider::Local => "local",
                PickerProvider::OpenAi => "gpt openai",
                PickerProvider::Anthropic => "claude anthropic",
                PickerProvider::Google => "gemini antigravity google",
            };
            let search = format!("{group} {family} {name} {}", choice.id()).to_lowercase();
            if query.split_whitespace().all(|word| search.contains(word)) {
                out.push(PickerRow { provider: pp, name, action: PickerAction::Choose(choice) });
            }
        };

        match provider {
            PickerProvider::Local => {
                let mut local: Vec<_> =
                    self.installs.keys().filter(|id| self.install(id) == Install::Installed).collect();
                local.sort();
                if local.is_empty() {
                    if "local on this computer downloads".contains(query) {
                        out.push(PickerRow {
                            provider: PickerProvider::Local,
                            name: "Browse downloads…".into(),
                            action: PickerAction::Downloads,
                        });
                    }
                } else {
                    for id in local {
                        push_choice("On this computer", PickerProvider::Local, ModelChoice::Local(id.clone()), None);
                    }
                }
            }
            PickerProvider::OpenAi | PickerProvider::Anthropic | PickerProvider::Google => {
                let p = provider.cloud().expect("cloud provider");
                let group = if p.uses_acp() { "Google Antigravity · ACP" } else { p.company() };
                if !self.account(p).connected() {
                    if format!("{group} {} connect", p.family()).to_lowercase().contains(query) {
                        out.push(PickerRow {
                            provider,
                            name: format!("Connect {group}…"),
                            action: PickerAction::Connect(p),
                        });
                    }
                    return;
                }
                for model in self.catalog.cloud.iter().filter(|m| m.provider == p) {
                    push_choice(
                        group,
                        provider,
                        ModelChoice::Cloud(CloudModelRef { provider: p, id: model.id.clone() }),
                        None,
                    );
                }
                match p {
                    CloudProvider::OpenAi => {
                        for m in &self.openai_models {
                            push_choice(
                                group,
                                provider,
                                ModelChoice::Cloud(CloudModelRef { provider: p, id: m.id.clone() }),
                                None,
                            );
                        }
                    }
                    CloudProvider::Google => {
                        push_choice(
                            group,
                            provider,
                            ModelChoice::Cloud(CloudModelRef {
                                provider: p,
                                id: tasuke_models::acp::DEFAULT_MODEL_ID.to_owned(),
                            }),
                            None,
                        );
                        let mut seen_bases: HashSet<String> = HashSet::new();
                        for m in &self.google_models {
                            let (base, eff) = split_effort_suffix(&m.id);
                            let variants = self.google_variants_for(base);
                            if eff.is_some() && variants.len() >= 2 {
                                if !seen_bases.insert(base.to_owned()) {
                                    continue;
                                }
                                let chosen_id = self.preferred_google_variant(base, &variants);
                                let display = strip_effort_label(&m.name).to_owned();
                                push_choice(
                                    group,
                                    provider,
                                    ModelChoice::Cloud(CloudModelRef { provider: p, id: chosen_id }),
                                    Some(display),
                                );
                            } else {
                                push_choice(
                                    group,
                                    provider,
                                    ModelChoice::Cloud(CloudModelRef { provider: p, id: m.id.clone() }),
                                    None,
                                );
                            }
                        }
                    }
                    CloudProvider::Anthropic => {}
                }
            }
        }
    }

    /// Rows for the inline picker: when `query` is empty, only the chosen
    /// company tab's rows appear; while typing, searches across every provider.
    pub(crate) fn picker_rows_for(&self, provider: PickerProvider, query: &str) -> Vec<PickerRow> {
        let q = query.trim().to_lowercase();
        let mut rows = Vec::new();
        if q.is_empty() {
            self.append_provider_rows(provider, "", &mut rows);
            return rows;
        }
        // Preserve canonical cross-provider search order so keyboard navigation matches expectations.
        let mut connections = Vec::new();
        for p in [PickerProvider::Local, PickerProvider::Anthropic, PickerProvider::OpenAi, PickerProvider::Google] {
            let mut batch = Vec::new();
            self.append_provider_rows(p, &q, &mut batch);
            for row in batch {
                if matches!(row.action, PickerAction::Connect(_)) {
                    connections.push(row);
                } else {
                    rows.push(row);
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
        if !self.models.picker_rows_for(picker.provider, &picker.query).iter().any(|r| r.action == action) {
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

    pub(super) fn set_thinking_effort(&mut self, effort: ThinkingEffort) {
        if let Some(ModelChoice::Cloud(ref cur)) = self.models.current_choice()
            && cur.provider == CloudProvider::Google
        {
            let (base, _) = split_effort_suffix(&cur.id);
            let variants = self.models.google_variants_for(base);
            if let Some((_, target_id)) = variants.into_iter().find(|(e, _)| *e == effort) {
                self.models.effort = Some(effort);
                let next = ModelChoice::Cloud(CloudModelRef { provider: CloudProvider::Google, id: target_id });
                self.select_model(next);
                if let Some(error) = &self.models.problem
                    && let Some(ComposerPanel::Models(panel)) = &mut self.composer_panel
                {
                    panel.error = Some(error.clone());
                }
                return;
            }
        }
        self.models.effort = Some(effort);
        #[cfg(feature = "live")]
        if let Some(choice) = self.models.current_choice()
            && let Backend::Live(env) = &self.backend
            && let Err(e) = crate::live::save_model(env, &choice, self.models.effort, &self.models.recent_models)
        {
            self.models.problem = Some(e.clone());
            if let Some(ComposerPanel::Models(panel)) = &mut self.composer_panel {
                panel.error = Some(e);
            }
            return;
        }
        self.models.problem = None;
        if let Some(ComposerPanel::Models(panel)) = &mut self.composer_panel {
            panel.error = None;
        }
    }

    pub(super) fn select_model(&mut self, choice: ModelChoice) {
        let mut recent = self.models.recent_models.clone();
        recent.retain(|m| m != &choice);
        recent.insert(0, choice.clone());
        recent.truncate(4);
        #[cfg(feature = "live")]
        if let Backend::Live(env) = &self.backend
            && let Err(e) = crate::live::save_model(env, &choice, self.models.effort, &recent)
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
        let rows = app.models.picker_rows_for(PickerProvider::Local, "two");
        assert_eq!(rows.iter().filter(|r| r.name == "two").count(), 1);
        assert!(app.models.picker_rows_for(PickerProvider::Local, "four").is_empty());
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
                .picker_rows_for(PickerProvider::OpenAi, "")
                .iter()
                .filter(|row| matches!(&row.action, PickerAction::Choose(ModelChoice::Cloud(c)) if c == &r))
                .count()
        };
        assert_eq!(count(&app.models), 1);
        app.models.set_account(p, Account::Absent);
        assert_eq!(count(&app.models), 0);
    }

    #[test]
    fn layered_provider_tabs_and_google_variant_grouping() {
        let mut app = Tasuke::fixture("home").unwrap();
        app.models.set_account(
            CloudProvider::Google,
            Account::Acp {
                agent_name: "Antigravity".into(),
                connected: true,
                binary_missing: false,
                error: None,
                models: Vec::new(),
            },
        );
        app.models.google_models = vec![
            CloudModelInfo { id: "gemini-4-neon-low".into(), name: "Gemini 4 Neon (Low)".into(), context: None },
            CloudModelInfo { id: "gemini-4-neon-medium".into(), name: "Gemini 4 Neon (Medium)".into(), context: None },
            CloudModelInfo { id: "gemini-4-neon-high".into(), name: "Gemini 4 Neon (High)".into(), context: None },
            CloudModelInfo { id: "gemini-4-neon-xhigh".into(), name: "Gemini 4 Neon (XHigh)".into(), context: None },
            CloudModelInfo { id: "gemini-pro-orchestrator-neon".into(), name: "Orchestrator (Neon)".into(), context: None },
        ];

        // Empty query keeps companies separate: Google tab has no Local or OpenAI rows.
        let google_rows = app.models.picker_rows_for(PickerProvider::Google, "");
        assert!(!google_rows.iter().any(|r| r.provider != PickerProvider::Google));
        let neon: Vec<_> = google_rows.iter().filter(|r| r.name == "Gemini 4 Neon").collect();
        assert_eq!(neon.len(), 1, "expected 4 effort variants collapsed into one row: {google_rows:?}");
        assert!(google_rows.iter().any(|r| r.name == "Orchestrator (Neon)"));

        // Google effort options list the 4 real ACP variants; fixed model reports none.
        let choice = ModelChoice::Cloud(CloudModelRef {
            provider: CloudProvider::Google,
            id: "gemini-4-neon-high".into(),
        });
        assert_eq!(
            app.models.thinking_options(&choice),
            vec![
                (ThinkingEffort::Low, "Low"),
                (ThinkingEffort::Medium, "Medium"),
                (ThinkingEffort::High, "High"),
                (ThinkingEffort::XHigh, "XHigh"),
            ]
        );
        assert_eq!(app.models.effective_effort(&choice), Some(ThinkingEffort::High));
        let orch = ModelChoice::Cloud(CloudModelRef {
            provider: CloudProvider::Google,
            id: "gemini-pro-orchestrator-neon".into(),
        });
        assert!(app.models.thinking_options(&orch).is_empty());
        assert_eq!(app.models.effective_effort(&orch), None);
    }
}
