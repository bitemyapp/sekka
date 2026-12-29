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
    Peer { host: String, id: ModelId },
}

impl ModelChoice {
    pub fn provider(&self) -> Option<CloudProvider> {
        match self {
            Self::Local(_) | Self::Peer { .. } => None,
            Self::Cloud(r) => Some(r.provider),
        }
    }

    pub fn host(&self) -> Option<&str> {
        match self {
            Self::Peer { host, .. } => Some(host.as_str()),
            Self::Local(_) | Self::Cloud(_) => None,
        }
    }

    pub fn is_peer(&self) -> bool {
        matches!(self, Self::Peer { .. })
    }

    fn id(&self) -> &str {
        match self {
            Self::Local(id) | Self::Peer { id, .. } => id.as_str(),
            Self::Cloud(r) => &r.id,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PickerProvider {
    Local,
    Fleet,
    OpenAi,
    Anthropic,
    Google,
}

impl PickerProvider {
    pub const ALL: [PickerProvider; 5] = [Self::Local, Self::Fleet, Self::OpenAi, Self::Anthropic, Self::Google];

    pub fn from_cloud(provider: Option<CloudProvider>) -> Self {
        match provider {
            None => Self::Local,
            Some(CloudProvider::OpenAi) => Self::OpenAi,
            Some(CloudProvider::Anthropic) => Self::Anthropic,
            Some(CloudProvider::Google) => Self::Google,
        }
    }

    pub fn from_choice(choice: Option<&ModelChoice>) -> Self {
        match choice {
            Some(ModelChoice::Peer { .. }) => Self::Fleet,
            Some(ModelChoice::Cloud(r)) => Self::from_cloud(Some(r.provider)),
            Some(ModelChoice::Local(_)) | None => Self::Local,
        }
    }

    pub fn cloud(self) -> Option<CloudProvider> {
        match self {
            Self::Local | Self::Fleet => None,
            Self::OpenAi => Some(CloudProvider::OpenAi),
            Self::Anthropic => Some(CloudProvider::Anthropic),
            Self::Google => Some(CloudProvider::Google),
        }
    }

    pub fn id_slug(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Fleet => "fleet",
            Self::OpenAi => "openai",
            Self::Anthropic => "anthropic",
            Self::Google => "google",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Local => "On this computer",
            Self::Fleet => "Fleet GPUs",
            Self::OpenAi => "OpenAI",
            Self::Anthropic => "Anthropic",
            Self::Google => "Google Antigravity",
        }
    }
}

/// Split an Antigravity ACP effort suffix (`-low`, `-medium`, `-high`, `-xhigh`,
/// or parenthesized ` (Low)` / ` (Medium)` / ` (High)` / ` (XHigh)`).
pub fn split_effort_suffix(id: &str) -> (&str, Option<ThinkingEffort>) {
    let trimmed = id.trim_end();
    for (suffix, effort) in [
        ("-xhigh", ThinkingEffort::XHigh),
        ("-high", ThinkingEffort::High),
        ("-medium", ThinkingEffort::Medium),
        ("-low", ThinkingEffort::Low),
        (" (xhigh)", ThinkingEffort::XHigh),
        (" (high)", ThinkingEffort::High),
        (" (medium)", ThinkingEffort::Medium),
        (" (low)", ThinkingEffort::Low),
    ] {
        if trimmed.len() > suffix.len() {
            let split = trimmed.len() - suffix.len();
            if trimmed.is_char_boundary(split) && trimmed[split..].eq_ignore_ascii_case(suffix) {
                let base = trimmed[..split].trim_end();
                if !base.is_empty() {
                    return (base, Some(effort));
                }
            }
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
    pub detail: Option<String>,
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
        Self { provider: PickerProvider::from_choice(current), ..Self::default() }
    }
}

pub enum ComposerPanel {
    Models(ModelPicker),
    Machines(ConvId),
    Permissions(ConvId),
    Context(ConvId),
}

impl Models {
    pub fn visible_picker_providers(&self) -> Vec<PickerProvider> {
        let show_fleet =
            !self.peer_models.is_empty() || matches!(self.current_choice(), Some(ModelChoice::Peer { .. }));
        if show_fleet {
            vec![
                PickerProvider::Local,
                PickerProvider::Fleet,
                PickerProvider::OpenAi,
                PickerProvider::Anthropic,
                PickerProvider::Google,
            ]
        } else {
            vec![
                PickerProvider::Local,
                PickerProvider::OpenAi,
                PickerProvider::Anthropic,
                PickerProvider::Google,
            ]
        }
    }

    pub fn current_choice(&self) -> Option<ModelChoice> {
        if let Some(r) = &self.cloud {
            return Some(ModelChoice::Cloud(r.clone()));
        }
        if let (Some(host), Some(id)) = (&self.peer_host, &self.in_use) {
            return Some(ModelChoice::Peer { host: host.clone(), id: id.clone() });
        }
        self.in_use.clone().map(ModelChoice::Local)
    }

    pub(crate) fn choice_label(&self, choice: &ModelChoice) -> String {
        let name = self.choice_name(choice);
        if let ModelChoice::Peer { host, .. } = choice {
            return format!("{host} · {name}");
        }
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
            ModelChoice::Peer { host, id } => self
                .peer_models
                .iter()
                .find(|(h, sm)| h.eq_ignore_ascii_case(host) && sm.id == id.0)
                .map(|(_, sm)| sm.name.clone())
                .or_else(|| self.catalog.get(id).map(|e| e.name.clone()))
                .unwrap_or_else(|| id.0.clone()),
            ModelChoice::Cloud(r) => self.cloud_name(r),
        }
    }

    /// Context window in tokens for `choice`, when known from the catalog or cloud list.
    pub(crate) fn context_window_for(&self, choice: Option<&ModelChoice>) -> Option<u64> {
        match choice? {
            ModelChoice::Local(id) => {
                let entry = self.catalog.get(id)?;
                if let Some(hw) = &self.hardware {
                    let f = tasuke_models::fit::fit(entry, hw, tasuke_models::fit::FitOptions::default());
                    if let Some(ctx) = crate::models::FitBar::of(entry, &f, hw).context {
                        return Some(u64::from(ctx.0));
                    }
                }
                Some(u64::from(entry.context.default.0))
            }
            ModelChoice::Peer { host, id } => self
                .peer_models
                .iter()
                .find(|(h, sm)| h.eq_ignore_ascii_case(host) && sm.id == id.0)
                .and_then(|(_, sm)| sm.context)
                .or_else(|| self.catalog.get(id).map(|e| u64::from(e.context.default.0))),
            ModelChoice::Cloud(r) => {
                let list = match r.provider {
                    CloudProvider::Anthropic => &self.anthropic_models,
                    CloudProvider::OpenAi => &self.openai_models,
                    CloudProvider::Google => &self.google_models,
                };
                list.iter()
                    .find(|m| m.id == r.id)
                    .and_then(|m| m.context)
                    .or_else(|| Some(r.provider.default_context()))
            }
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
            ModelChoice::Local(_) | ModelChoice::Peer { .. } => {
                vec![(ThinkingEffort::Off, "Off"), (ThinkingEffort::High, "On")]
            }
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
            ModelChoice::Local(_) | ModelChoice::Peer { .. } => Some(if self.effort == Some(ThinkingEffort::Off) {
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
                PickerProvider::Fleet => "fleet peer gpu",
                PickerProvider::OpenAi => "gpt openai",
                PickerProvider::Anthropic => "claude anthropic",
                PickerProvider::Google => "gemini antigravity google",
            };
            let search = format!("{group} {family} {name} {}", choice.id()).to_lowercase();
            if query.split_whitespace().all(|word| search.contains(word)) {
                out.push(PickerRow { provider: pp, name, detail: None, action: PickerAction::Choose(choice) });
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
                            detail: None,
                            action: PickerAction::Downloads,
                        });
                    }
                } else {
                    for id in local {
                        push_choice("On this computer", PickerProvider::Local, ModelChoice::Local(id.clone()), None);
                    }
                }
            }
            PickerProvider::Fleet => {
                for (host, sm) in &self.peer_models {
                    let choice = ModelChoice::Peer { host: host.clone(), id: ModelId::new(sm.id.clone()) };
                    if !seen.insert(choice.clone()) {
                        continue;
                    }
                    let search = format!("fleet peer gpu {host} {} {}", sm.name, sm.id).to_lowercase();
                    if query.split_whitespace().all(|word| search.contains(word)) {
                        let detail = if sm.loaded {
                            format!("{host} · loaded")
                        } else {
                            host.clone()
                        };
                        out.push(PickerRow {
                            provider: PickerProvider::Fleet,
                            name: sm.name.clone(),
                            detail: Some(detail),
                            action: PickerAction::Choose(choice),
                        });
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
                            detail: None,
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
                    CloudProvider::Anthropic => {
                        for m in &self.anthropic_models {
                            push_choice(
                                group,
                                provider,
                                ModelChoice::Cloud(CloudModelRef { provider: p, id: m.id.clone() }),
                                None,
                            );
                        }
                    }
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
        for p in [
            PickerProvider::Local,
            PickerProvider::Fleet,
            PickerProvider::Anthropic,
            PickerProvider::OpenAi,
            PickerProvider::Google,
        ] {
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

    pub fn choice_available(&self, choice: &ModelChoice) -> bool {
        match choice {
            ModelChoice::Local(id) => self.install(id) == Install::Installed,
            ModelChoice::Peer { host, id } => self
                .peer_models
                .iter()
                .any(|(h, sm)| h.eq_ignore_ascii_case(host) && sm.id == id.0),
            ModelChoice::Cloud(r) => self.account(r.provider).connected(),
        }
    }

    fn fastest_cloud_for(&self, provider: CloudProvider) -> Option<CloudModelRef> {
        if !self.account(provider).connected() {
            return None;
        }
        match provider {
            CloudProvider::Anthropic => {
                let id = self
                    .anthropic_models
                    .iter()
                    .find(|m| id_has_token(&m.id, "haiku"))
                    .map(|m| m.id.clone())
                    .or_else(|| {
                        self.catalog
                            .cloud
                            .iter()
                            .find(|c| c.provider == CloudProvider::Anthropic && id_has_token(&c.id, "haiku"))
                            .map(|c| c.id.clone())
                    })
                    .unwrap_or_else(|| "claude-haiku-5-5".to_owned());
                Some(CloudModelRef { provider, id })
            }
            CloudProvider::OpenAi => {
                let mut candidates: Vec<&str> = self.openai_models.iter().map(|m| m.id.as_str()).collect();
                for c in self.catalog.cloud.iter().filter(|c| c.provider == CloudProvider::OpenAi) {
                    if !candidates.contains(&c.id.as_str()) {
                        candidates.push(c.id.as_str());
                    }
                }
                let pick = candidates
                    .iter()
                    .filter_map(|&id| fast_model_rank(id).map(|rank| (rank, id)))
                    .min_by_key(|(rank, _)| *rank)
                    .map(|(_, id)| id);
                pick.map(|id| CloudModelRef { provider, id: id.to_owned() })
            }
            CloudProvider::Google => {
                let pick = self
                    .google_models
                    .iter()
                    .filter_map(|m| fast_model_rank(&m.id).map(|rank| (rank, m.id.as_str())))
                    .min_by_key(|(rank, _)| *rank)
                    .map(|(_, id)| id);
                if let Some(id) = pick {
                    Some(CloudModelRef { provider, id: id.to_owned() })
                } else if self.google_models.is_empty() {
                    Some(CloudModelRef { provider, id: tasuke_models::acp::DEFAULT_MODEL_ID.to_owned() })
                } else {
                    None
                }
            }
        }
    }

    /// Best automatic model for instant conversation titles given the active model and connected providers.
    pub fn auto_title_model(&self) -> Option<ModelChoice> {
        match self.current_choice() {
            Some(ModelChoice::Cloud(cur)) => self
                .fastest_cloud_for(cur.provider)
                .map(ModelChoice::Cloud)
                .or(Some(ModelChoice::Cloud(cur))),
            Some(ModelChoice::Local(id)) => Some(ModelChoice::Local(id)),
            Some(ModelChoice::Peer { host, id }) => Some(ModelChoice::Peer { host, id }),
            None => {
                for p in [CloudProvider::Google, CloudProvider::OpenAi, CloudProvider::Anthropic] {
                    if let Some(r) = self.fastest_cloud_for(p) {
                        return Some(ModelChoice::Cloud(r));
                    }
                }
                let mut local: Vec<_> = self
                    .installs
                    .keys()
                    .filter(|id| self.install(id) == Install::Installed)
                    .collect();
                local.sort_by_key(|id| {
                    let is_fast = self
                        .catalog
                        .get(id)
                        .is_some_and(|e| e.roles.contains(&tasuke_models::Role::Fast));
                    (!is_fast, id.as_str())
                });
                local.first().map(|id| ModelChoice::Local((*id).clone()))
            }
        }
    }

    /// Effective model used for background text generation (titles), honoring the user's
    /// explicit `title_model` when available and falling back to [`Self::auto_title_model`].
    pub fn resolved_title_model(&self) -> Option<ModelChoice> {
        if let Some(explicit) = &self.title_model
            && self.choice_available(explicit)
        {
            return Some(explicit.clone());
        }
        self.auto_title_model()
    }

    /// Whether background title generation can run immediately on turn submission without
    /// contending with `llama-server` (`parallel = 1`) on the same host.
    pub fn can_title_in_parallel(&self) -> bool {
        match (self.current_choice(), self.resolved_title_model()) {
            (Some(ModelChoice::Local(_)), Some(ModelChoice::Local(_))) => false,
            (Some(ModelChoice::Peer { host: a, .. }), Some(ModelChoice::Peer { host: b, .. })) => {
                !a.eq_ignore_ascii_case(&b)
            }
            _ => true,
        }
    }

    /// Selectable models for the Fast model popover (connected cloud models and installed local models).
    pub(crate) fn title_model_choices(&self) -> Vec<(PickerProvider, ModelChoice, String)> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();

        for p in [CloudProvider::Google, CloudProvider::OpenAi, CloudProvider::Anthropic] {
            if !self.account(p).connected() {
                continue;
            }
            let pp = PickerProvider::from_cloud(Some(p));
            let mut items: Vec<(u8, String, String)> = Vec::new();
            let push_cloud = |id: &str, name: &str, list: &mut Vec<(u8, String, String)>| {
                let rank = fast_model_rank(id).unwrap_or(10);
                list.push((rank, id.to_owned(), name.to_owned()));
            };
            match p {
                CloudProvider::Google => {
                    for m in &self.google_models {
                        push_cloud(&m.id, &m.name, &mut items);
                    }
                    for c in self.catalog.cloud.iter().filter(|c| c.provider == p) {
                        push_cloud(&c.id, &c.name, &mut items);
                    }
                }
                CloudProvider::OpenAi => {
                    for c in self.catalog.cloud.iter().filter(|c| c.provider == p) {
                        push_cloud(&c.id, &c.name, &mut items);
                    }
                    for m in &self.openai_models {
                        push_cloud(&m.id, &m.name, &mut items);
                    }
                }
                CloudProvider::Anthropic => {
                    for c in self.catalog.cloud.iter().filter(|c| c.provider == p) {
                        push_cloud(&c.id, &c.name, &mut items);
                    }
                    for m in &self.anthropic_models {
                        push_cloud(&m.id, &m.name, &mut items);
                    }
                }
            }
            items.sort_by(|a, b| a.0.cmp(&b.0).then(a.2.cmp(&b.2)));
            for (_, id, name) in items {
                let choice = ModelChoice::Cloud(CloudModelRef { provider: p, id });
                if seen.insert(choice.clone()) {
                    out.push((pp, choice, name));
                }
            }
        }

        let mut local: Vec<_> = self
            .installs
            .keys()
            .filter(|id| self.install(id) == Install::Installed)
            .collect();
        local.sort_by_key(|id| {
            let is_fast = self
                .catalog
                .get(id)
                .is_some_and(|e| e.roles.contains(&tasuke_models::Role::Fast));
            (!is_fast, id.as_str())
        });
        for id in local {
            let choice = ModelChoice::Local(id.clone());
            if seen.insert(choice.clone()) {
                let name = self.choice_name(&choice);
                out.push((PickerProvider::Local, choice, name));
            }
        }
        for (host, sm) in &self.peer_models {
            let choice = ModelChoice::Peer { host: host.clone(), id: ModelId::new(sm.id.clone()) };
            if seen.insert(choice.clone()) {
                out.push((PickerProvider::Fleet, choice, format!("{} · {host}", sm.name)));
            }
        }
        out
    }
}

fn id_has_token(id: &str, tok: &str) -> bool {
    id.to_ascii_lowercase().split(|c: char| !c.is_ascii_alphanumeric()).any(|part| part == tok)
}

fn fast_model_rank(id: &str) -> Option<u8> {
    let low = id.trim().to_ascii_lowercase();
    if low.is_empty() || low == tasuke_models::acp::DEFAULT_MODEL_ID {
        return None;
    }
    let heavy_effort = low.ends_with("-high") || low.ends_with("-xhigh");
    let is_flash = id_has_token(&low, "flash");
    let is_flash_lite = low.contains("flash-lite") || (is_flash && id_has_token(&low, "lite"));
    if is_flash_lite && !heavy_effort {
        Some(0)
    } else if is_flash_lite {
        Some(1)
    } else if is_flash && !heavy_effort {
        Some(2)
    } else if is_flash {
        Some(3)
    } else if id_has_token(&low, "nano") {
        Some(4)
    } else if id_has_token(&low, "mini") || id_has_token(&low, "haiku") {
        Some(5)
    } else {
        None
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
        let rows = self.models.picker_rows_for(picker.provider, &picker.query);
        let Some(row_idx) = rows.iter().position(|r| r.action == action) else {
            return;
        };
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
                if let Some(ComposerPanel::Models(panel)) = &mut self.composer_panel {
                    panel.highlighted = row_idx;
                    panel.error = None;
                }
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
                if let Some(ComposerPanel::Models(panel)) = &mut self.composer_panel {
                    panel.error = self.models.problem.clone();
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
                self.models.peer_host = None;
                self.models.cloud = None;
                ModelState::Asleep
            }
            ModelChoice::Peer { host, id } => {
                self.models.in_use = Some(id);
                self.models.peer_host = Some(host);
                self.models.cloud = None;
                ModelState::Peer
            }
            ModelChoice::Cloud(r) => {
                let p = r.provider;
                self.models.in_use = None;
                self.models.peer_host = None;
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

    #[test]
    fn fast_title_model_auto_resolution_and_parallel_guard() {
        let mut app = Tasuke::fixture("home").unwrap();
        let local_id = app.models.in_use.clone().expect("home fixture local model");
        assert_eq!(app.models.auto_title_model(), Some(ModelChoice::Local(local_id.clone())));
        assert!(!app.models.can_title_in_parallel(), "local+local must defer until turn finish");

        // Connect Google with a Flash model alongside Neon High.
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
            CloudModelInfo { id: "gemini-4-neon-high".into(), name: "Gemini 4 Neon (High)".into(), context: None },
            CloudModelInfo { id: "gemini-4-flash".into(), name: "Gemini 4 Flash".into(), context: None },
            CloudModelInfo { id: "gemini-4-flash-lite".into(), name: "Gemini 4 Flash Lite".into(), context: None },
        ];
        let google_neon = ModelChoice::Cloud(CloudModelRef {
            provider: CloudProvider::Google,
            id: "gemini-4-neon-high".into(),
        });
        let google_flash_lite = ModelChoice::Cloud(CloudModelRef {
            provider: CloudProvider::Google,
            id: "gemini-4-flash-lite".into(),
        });

        // Explicit cloud title model allows parallel titling even during a local chat turn.
        app.models.title_model = Some(google_flash_lite.clone());
        assert_eq!(app.models.resolved_title_model(), Some(google_flash_lite.clone()));
        assert!(app.models.can_title_in_parallel());

        // Switching main chat to Google Neon + Auto title model selects Flash Lite and runs in parallel.
        app.models.title_model = None;
        app.use_cloud(CloudModelRef { provider: CloudProvider::Google, id: "gemini-4-neon-high".into() });
        assert_eq!(app.models.auto_title_model(), Some(google_flash_lite));
        assert!(app.models.can_title_in_parallel());

        // Anthropic selects Haiku automatically.
        app.models.set_account(CloudProvider::Anthropic, Account::Connected { hint: "sk-ant".into(), from_env: false });
        app.use_cloud(CloudModelRef { provider: CloudProvider::Anthropic, id: "claude-sonnet-5-5".into() });
        assert_eq!(
            app.models.auto_title_model(),
            Some(ModelChoice::Cloud(CloudModelRef {
                provider: CloudProvider::Anthropic,
                id: "claude-haiku-5-5".into(),
            }))
        );

        // OpenAI selects mini/nano without matching "gemini".
        app.models.set_account(CloudProvider::OpenAi, Account::Connected { hint: "sk-oa".into(), from_env: false });
        app.models.openai_models = vec![
            CloudModelInfo { id: "gpt-6.3-astra".into(), name: "GPT-6.3 Astra".into(), context: None },
            CloudModelInfo { id: "gpt-5.4-mini".into(), name: "GPT-5.4 Mini".into(), context: None },
            CloudModelInfo { id: "gpt-5.4-nano".into(), name: "GPT-5.4 Nano".into(), context: None },
        ];
        app.use_cloud(CloudModelRef { provider: CloudProvider::OpenAi, id: "gpt-6.3-astra".into() });
        assert_eq!(
            app.models.auto_title_model(),
            Some(ModelChoice::Cloud(CloudModelRef {
                provider: CloudProvider::OpenAi,
                id: "gpt-5.4-nano".into(),
            }))
        );

        // Explicit title_model falls back to auto when its provider disconnects.
        app.models.title_model = Some(google_neon.clone());
        assert_eq!(app.models.resolved_title_model(), Some(google_neon));
        app.models.set_account(CloudProvider::Google, Account::Absent);
        assert_eq!(
            app.models.resolved_title_model(),
            Some(ModelChoice::Cloud(CloudModelRef {
                provider: CloudProvider::OpenAi,
                id: "gpt-5.4-nano".into(),
            }))
        );
    }

    #[test]
    fn fleet_provider_visibility_search_and_parallel_title_checks() {
        let mut app = Tasuke::fixture("home").unwrap();
        assert!(!app.models.visible_picker_providers().contains(&PickerProvider::Fleet));

        app.models.peer_models = vec![
            (
                "sekka-5090".into(),
                tasuke_models::SharedModelInfo {
                    id: "gemma-4-31b".into(),
                    name: "Gemma 4 31B".into(),
                    context: Some(32768),
                    vision: true,
                    loaded: true,
                },
            ),
            (
                "sekka-other".into(),
                tasuke_models::SharedModelInfo {
                    id: "qwen3.8-27b".into(),
                    name: "Qwen 3.8 27B".into(),
                    context: Some(32768),
                    vision: false,
                    loaded: false,
                },
            ),
        ];
        assert!(app.models.visible_picker_providers().contains(&PickerProvider::Fleet));

        let fleet_rows = app.models.picker_rows_for(PickerProvider::Fleet, "");
        assert_eq!(fleet_rows.len(), 2);
        assert_eq!(fleet_rows[0].detail.as_deref(), Some("sekka-5090 · loaded"));
        assert_eq!(fleet_rows[1].detail.as_deref(), Some("sekka-other"));

        let search_rows = app.models.picker_rows_for(PickerProvider::Local, "5090");
        assert_eq!(search_rows.len(), 1);
        assert_eq!(
            search_rows[0].action,
            PickerAction::Choose(ModelChoice::Peer {
                host: "sekka-5090".into(),
                id: ModelId::new("gemma-4-31b"),
            })
        );

        let peer_5090 = ModelChoice::Peer { host: "sekka-5090".into(), id: ModelId::new("gemma-4-31b") };
        let peer_other = ModelChoice::Peer { host: "sekka-other".into(), id: ModelId::new("qwen3.8-27b") };
        assert!(app.models.title_model_choices().iter().any(|(pp, c, _)| *pp == PickerProvider::Fleet && c == &peer_5090));

        app.select_model(peer_5090.clone());
        assert_eq!(app.chip.state, ModelState::Peer);
        // Same host -> serialized (cannot title in parallel).
        app.models.title_model = Some(peer_5090);
        assert!(!app.models.can_title_in_parallel());
        // Different peer host -> parallel OK.
        app.models.title_model = Some(peer_other);
        assert!(app.models.can_title_in_parallel());
        // Peer + cloud -> parallel OK.
        app.models.set_account(CloudProvider::Anthropic, Account::Connected { hint: "sk-ant".into(), from_env: false });
        app.models.title_model = Some(ModelChoice::Cloud(CloudModelRef {
            provider: CloudProvider::Anthropic,
            id: "claude-haiku-5-5".into(),
        }));
        assert!(app.models.can_title_in_parallel());

        // Empty peer_models still shows Fleet tab while current choice is Peer.
        app.models.peer_models.clear();
        assert!(app.models.visible_picker_providers().contains(&PickerProvider::Fleet));
    }
}
