//! Dedicated `Usage & Limits` dashboard (`Page::Usage`, `❖U`):
//! - **Limits**: per-account provider rate limits & subscription quota windows.
//! - **Tokens**: 24h / 7d / 30d / 90d KPIs, interactive stacked activity chart
//!   (by model or by token composition), detailed per-model breakdown with
//!   click-to-filter, and top conversations with jump-to-thread.
//! - **Est. Cost**: API-equivalent spend & cache-savings breakdown by model and
//!   conversation (local models $0).

use aizome_kit::prelude::*;
use aizome_kit::sidestep_ui::Cursor;
use aizome_kit::sidestep_ui::kurbo::Rect;
use aizome_kit::widgets::layout::{column as column_of, row as row_of, stack as stack_of};
use aizome_kit::{column, row};
use tasuke_models::{
    BucketModelSlice, CloudProvider, ExternalLimitSnapshot, LimitAuthKind, LimitStatus, ModelRates, ModelUsageRow,
    RateLimitSnapshot, RateLimitWindow, SessionUsageRow, UsageBucket, UsageRange, UsageReport, UsageTotals,
    estimate_cost_breakdown_usd, reference_rates,
};

use super::brand_icons::{Brand, brand_icon};
use super::context::{format_age, format_countdown, format_tokens, limit_bar, limit_role, usage_settings_url};
use super::models::tag;
use super::{WIDE, note, panel};
use crate::app::{Account, Msg, Page, Tasuke, UsageChartMode, UsageTab};

const TABS: [&str; 3] = ["Limits", "Tokens", "Est. Cost"];
const RANGES: [&str; 4] = ["24h", "7d", "30d", "90d"];
const TOKEN_CHART_MODES: [&str; 2] = ["By model", "By type"];
const COST_CHART_MODES: [&str; 2] = ["By model", "Total"];
const MAX_MODEL_SERIES: usize = 5;
const INITIAL_SESSIONS_SHOWN: usize = 6;
const Y_AXIS_WIDTH: f64 = 46.0;
const CHART_HEIGHT: f64 = 116.0;

pub fn view(app: &Tasuke) -> Element<Msg> {
    let up = &app.usage_panel;
    let refresh_label = if up.loading { "Refreshing…" } else { "Refresh" };
    let header = row![
        column![
            text("Usage & Limits").size(22.0).weight(700.0),
            text("Provider rate limits, token consumption, and API-equivalent cost estimates across your conversations.")
                .size(13.0)
                .role(Role::Text2)
                .wrap()
                .line_height(1.4),
        ]
        .spacing(4.0)
        .width(Fill),
        button(refresh_label)
            .icon(Icon::RefreshCw)
            .compact()
            .enabled(!up.loading)
            .on_press(Msg::UsageRefresh)
            .id("usage-refresh"),
    ]
    .spacing(12.0)
    .align(Align::Start)
    .width(Fill);

    let tab_bar = segmented(TABS, Some(up.tab.index()))
        .on_select(|i| Msg::UsageTab(UsageTab::from_index(i)))
        .id("usage-tabs");
    let range_idx = UsageRange::DASHBOARD.iter().position(|&r| r == up.range).unwrap_or(1);
    let mut controls = row![tab_bar, spacer()].spacing(12.0).align(Align::Center).width(Fill);
    let peer_names: Vec<String> = app
        .machines
        .machines
        .iter()
        .filter(|m| m.reachable || up.machine.as_deref().is_some_and(|sel| sel.eq_ignore_ascii_case(&m.name)))
        .map(|m| m.name.clone())
        .collect();
    if !peer_names.is_empty() {
        let mut labels: Vec<String> = Vec::with_capacity(peer_names.len() + 1);
        labels.push(app.machines.local_label().to_owned());
        labels.extend(peer_names.iter().cloned());
        let active_idx = up
            .machine
            .as_deref()
            .and_then(|sel| peer_names.iter().position(|n| n.eq_ignore_ascii_case(sel)).map(|i| i + 1))
            .unwrap_or(0);
        let scope_names = peer_names;
        controls = controls.push(
            segmented(labels, Some(active_idx))
                .on_select(move |i| {
                    let next = if i == 0 { None } else { scope_names.get(i - 1).cloned() };
                    Msg::UsageMachine(next)
                })
                .id("usage-machine"),
        );
    }
    if up.tab != UsageTab::Limits {
        controls = controls.push(
            segmented(RANGES, Some(range_idx))
                .on_select(|i| {
                    let r = UsageRange::DASHBOARD.get(i).copied().unwrap_or(UsageRange::Days7);
                    Msg::UsageRange(r)
                })
                .id("usage-range"),
        );
    }

    let mut sections: Vec<Element<Msg>> = vec![header.into(), controls.into()];

    if let Some(err) = &up.error {
        sections.push(panel(note(Icon::CircleAlert, Role::Warning, err.clone())));
    } else if up.tab == UsageTab::Limits
        && let Some(notice) = &up.probe_notice
    {
        sections.push(panel(note(Icon::Info, Role::Accent, notice.clone())));
    }

    match up.tab {
        UsageTab::Limits => sections.extend(limits_view(app)),
        UsageTab::Tokens => sections.extend(tokens_view(app)),
        UsageTab::Cost => sections.extend(cost_view(app)),
    }

    scroll(
        container(column_of(sections).spacing(16.0).max_width(WIDE))
            .align_x(Align::Center)
            .padding([24.0, 32.0, 32.0, 32.0])
            .width(Fill),
    )
    .key("usage")
    .into()
}

fn limits_view(app: &Tasuke) -> Vec<Element<Msg>> {
    let now_secs = (app.now() / 1000).max(0) as u64;
    let is_remote = app.usage_panel.machine.is_some();
    let store = match (&app.usage_panel.machine, &app.usage_panel.remote_limits) {
        (Some(_), Some(remote)) => remote,
        (Some(_), None) => {
            return vec![loading_or_empty(app.usage_panel.loading, app.usage_panel.range)];
        }
        (None, _) => &app.models.rate_limits,
    };

    let mut cards: Vec<Element<Msg>> = Vec::new();
    let mut rendered_keys: Vec<(CloudProvider, LimitAuthKind, String)> = Vec::new();

    let mut snaps = store.snapshots.clone();
    snaps.sort_by(|a, b| a.provider.cmp(&b.provider).then_with(|| b.observed_at.cmp(&a.observed_at)));
    for snap in &snaps {
        if snap.windows.is_empty() {
            continue;
        }
        rendered_keys.push((snap.provider, snap.auth_kind, snap.account_key.clone()));
        cards.push(limit_snapshot_card(snap, now_secs));
    }

    // 2. External CLI subscriptions (e.g. OpenCode Go).
    let mut externals = store.external.clone();
    externals.sort_by(|a, b| a.name.cmp(&b.name));
    for ext in &externals {
        cards.push(external_limit_card(ext, now_secs));
    }

    // 3. Connected local cloud accounts that have not yet reported a snapshot.
    if !is_remote {
        for provider in CloudProvider::ALL {
            let acct = app.models.account(provider);
            if !acct.connected() {
                continue;
            }
            let auth_kind = acct.limit_auth_kind();
            let already = rendered_keys.iter().any(|(p, ak, _)| *p == provider && auth_kind.is_none_or(|k| *ak == k));
            if !already {
                cards.push(connected_placeholder_card(provider, acct, app.usage_panel.loading));
            }
        }
    }

    if cards.is_empty() {
        let heading = match &app.usage_panel.machine {
            Some(host) => format!("No cloud rate limits recorded on {host}"),
            None => "Local models have no rate limits".to_owned(),
        };
        let sub = match &app.usage_panel.machine {
            Some(_) => "Cloud rate limits appear here once turns run on this machine or after clicking Refresh to probe installed Claude Code, Antigravity, Codex, and OpenCode CLIs.",
            None => "Connect Anthropic, OpenAI, or Google in Models — or click Refresh to probe installed Claude Code, Antigravity, Codex, and OpenCode CLIs.",
        };
        let mut head = row![
            icon(Icon::Laptop).size(15.0).role(Role::Accent),
            text(heading).size(14.0).weight(600.0),
            spacer(),
        ]
        .spacing(8.0)
        .align(Align::Center)
        .width(Fill);
        if !is_remote {
            head = head.push(button("Connect a cloud account…").toolbar().on_press(Msg::Show(Page::Models)));
        }
        cards.push(panel(
            column![
                head,
                text(sub).size(12.5).role(Role::Text2).wrap().line_height(1.45),
            ]
            .spacing(8.0)
            .width(Fill),
        ));
    } else {
        cards.push(panel(
            row![
                icon(Icon::Laptop).size(14.0).role(Role::Text2),
                text("Local models").size(13.0).weight(600.0),
                tag("Unlimited · $0", Role::Success),
                spacer(),
                text(match &app.usage_panel.machine {
                    Some(host) => format!("Runs on {host}'s hardware"),
                    None => "Runs on your own hardware".to_owned(),
                })
                .size(12.0)
                .role(Role::Text3),
            ]
            .spacing(8.0)
            .align(Align::Center)
            .width(Fill),
        ));
    }

    cards
}

fn limit_snapshot_card(snap: &RateLimitSnapshot, now_secs: u64) -> Element<Msg> {
    let title = snap
        .account_label
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{} · {}", snap.provider.company(), snap.auth_kind.label()));

    let source = snap.source.as_deref().filter(|s| !s.is_empty());
    let auth_label = snap.auth_kind.label();
    let mut header_row: Vec<Element<Msg>> = vec![
        brand_icon(Brand::from_provider(Some(snap.provider)), 16.0, false),
        text(snap.provider.company()).size(14.0).weight(600.0).into(),
    ];
    let source_subsumes_auth = source.is_some_and(|s| s.starts_with(auth_label));
    if !source_subsumes_auth {
        header_row.push(tag(auth_label, Role::Text3));
    }
    if let Some(src) = source.filter(|s| *s != auth_label) {
        header_row.push(tag(src, Role::Accent));
    }
    if let Some(plan) = snap.plan.as_deref().filter(|p| !p.is_empty() && !title.contains(*p)) {
        header_row.push(tag(plan, Role::Text3));
    }
    if title != snap.provider.company() && title != snap.auth_kind.label() {
        header_row.push(text(title).size(12.0).role(Role::Text3).into());
    }
    header_row.push(spacer().into());
    header_row.push(text(format!("Updated {}", format_age(snap.observed_at, now_secs))).size(11.5).role(Role::Text3).into());

    let mut body = column![row_of(header_row).spacing(8.0).align(Align::Center).width(Fill)]
        .spacing(12.0)
        .width(Fill);

    for w in &snap.windows {
        body = body.push(limit_window_row(w, now_secs));
    }

    let url = usage_settings_url(snap);
    let note_text = snap.note.as_deref().filter(|n| !n.is_empty());
    if url.is_some() || note_text.is_some() {
        let mut footer = row![].spacing(10.0).align(Align::Center).width(Fill);
        if let Some(n) = note_text {
            footer = footer.push(text(n.to_owned()).size(11.5).role(Role::Text3).wrap());
        }
        footer = footer.push(spacer());
        if let Some(u) = url {
            footer = footer.push(
                button("Manage usage ↗").toolbar().on_press(Msg::OpenLink(u.to_owned())).tooltip(u),
            );
        }
        body = body.push(footer);
    }

    panel(body)
}

fn limit_window_row(w: &RateLimitWindow, now_secs: u64) -> Element<Msg> {
    let util = w.effective_utilization(now_secs);
    let role = limit_role(w, now_secs);
    let pct = (util * 100.0).round() as u64;
    let mut left: Vec<Element<Msg>> = vec![text(w.label.clone()).size(12.5).weight(550.0).into()];
    if w.effective_status(now_secs) == LimitStatus::Rejected {
        left.push(tag("Limit hit", Role::Danger));
    } else if w.is_using_overage && !w.is_expired(now_secs) {
        left.push(tag("Extra Usage", Role::Warning));
    } else if w.is_expired(now_secs) {
        left.push(tag("Reset", Role::Success));
    }
    let right_val = match (w.remaining, w.limit) {
        (Some(rem), Some(lim)) if !w.is_expired(now_secs) => {
            format!("{pct}% ({} / {} left)", format_tokens(rem), format_tokens(lim))
        }
        _ => format!("{pct}%"),
    };
    let mut right: Vec<Element<Msg>> = vec![text(right_val).mono().size(12.0).weight(600.0).role(role).into()];
    if let Some(resets_at) = w.resets_at {
        right.push(text(format!("· {}", format_countdown(resets_at, now_secs))).size(11.5).role(Role::Text3).into());
    }
    let mut win_col = column![
        row![
            row_of(left).spacing(7.0).align(Align::Center),
            spacer(),
            row_of(right).spacing(6.0).align(Align::Center),
        ]
        .align(Align::Center)
        .width(Fill),
        limit_bar(util, role),
    ]
    .spacing(5.0)
    .width(Fill);
    if let Some(detail) = w.detail.as_deref().filter(|d| !d.is_empty()) {
        win_col = win_col.push(text(detail.to_owned()).size(11.0).role(Role::Text3).wrap().line_height(1.35));
    }
    win_col.into()
}

fn external_limit_card(ext: &ExternalLimitSnapshot, now_secs: u64) -> Element<Msg> {
    let mut header_row: Vec<Element<Msg>> = vec![
        if ext.id.starts_with("opencode") {
            brand_icon(Brand::OpenCode, 16.0, false)
        } else {
            icon(Icon::Laptop).size(16.0).role(Role::Text2).into()
        },
        text(ext.name.clone()).size(14.0).weight(600.0).into(),
    ];
    if let Some(src) = ext.source.as_deref().filter(|s| !s.is_empty()) {
        header_row.push(tag(src, Role::Accent));
    }
    if let Some(plan) = ext.plan.as_deref().filter(|p| !p.is_empty() && !ext.name.contains(*p)) {
        header_row.push(tag(plan, Role::Success));
    }
    if let Some(acct) = ext.account_label.as_deref().filter(|a| !a.is_empty()) {
        header_row.push(text(acct.to_owned()).size(12.0).role(Role::Text3).into());
    }
    header_row.push(spacer().into());
    header_row.push(
        text(format!("Updated {}", format_age(ext.observed_at, now_secs)))
            .size(11.5)
            .role(Role::Text3)
            .into(),
    );

    let mut body = column![row_of(header_row).spacing(8.0).align(Align::Center).width(Fill)]
        .spacing(10.0)
        .width(Fill);

    for w in &ext.windows {
        body = body.push(limit_window_row(w, now_secs));
    }

    if !ext.models.is_empty() {
        const MAX_SHOWN: usize = 12;
        let shown: Vec<&str> = ext.models.iter().take(MAX_SHOWN).map(String::as_str).collect();
        let extra = ext.models.len().saturating_sub(shown.len());
        let line = if extra > 0 {
            format!("Models ({}): {}  +{extra} more", ext.models.len(), shown.join(", "))
        } else {
            format!("Models ({}): {}", ext.models.len(), shown.join(", "))
        };
        let full_tip = ext.models.join(", ");
        body = body.push(
            text(line)
                .size(11.5)
                .role(Role::Text2)
                .wrap()
                .line_height(1.4)
                .tooltip(full_tip),
        );
    }

    if let Some(local) = ext.local_summary.as_deref().filter(|s| !s.is_empty()) {
        body = body.push(text(local.to_owned()).mono().size(11.0).role(Role::Text2));
    }

    let note_text = ext.note.as_deref().filter(|n| !n.is_empty());
    let url = ext.manage_url.as_deref().filter(|u| !u.is_empty());
    if note_text.is_some() || url.is_some() {
        let mut footer = row![].spacing(10.0).align(Align::Center).width(Fill);
        if let Some(n) = note_text {
            footer = footer.push(text(n.to_owned()).size(11.5).role(Role::Text3).wrap());
        }
        footer = footer.push(spacer());
        if let Some(u) = url {
            footer = footer.push(
                button("Manage usage ↗").toolbar().on_press(Msg::OpenLink(u.to_owned())).tooltip(u),
            );
        }
        body = body.push(footer);
    }

    panel(body)
}

fn connected_placeholder_card(provider: CloudProvider, acct: &Account, loading: bool) -> Element<Msg> {
    let (auth_label, detail, url, can_probe) = match (provider, acct) {
        (CloudProvider::Anthropic, Account::ClaudeCli { label, .. }) => (
            label.as_str(),
            "Click Probe limits to fetch 5-hour, weekly, and model-scoped quota bars from the official Claude Code CLI, or run a Claude turn.",
            Some(tasuke_models::claude_cli::CLAUDE_USAGE_SETTINGS_URL),
            true,
        ),
        (CloudProvider::OpenAi, Account::Subscription { label, .. }) => (
            label.as_str(),
            "Click Probe limits if Codex CLI is signed in to read your 5-hour & weekly bars, or manage plan usage on chatgpt.com. Any HTTP rate-limit headers from Responses turns also appear here.",
            Some(tasuke_models::chatgpt::CHATGPT_USAGE_SETTINGS_URL),
            true,
        ),
        (CloudProvider::Google, Account::Acp { agent_name, .. }) => (
            agent_name.as_str(),
            "Click Probe limits to fetch 5-hour and weekly quota buckets from the official Antigravity CLI (`agy usage --json`).",
            None,
            true,
        ),
        (_, Account::Connected { hint, .. }) => (
            hint.as_str(),
            "Per-minute request and token rate-limit headers will populate automatically after your next API turn.",
            None,
            false,
        ),
        _ => (
            "Connected",
            "Rate limits populate automatically as you run turns with this provider.",
            None,
            false,
        ),
    };

    let mut header: Vec<Element<Msg>> = vec![
        brand_icon(Brand::from_provider(Some(provider)), 16.0, false),
        text(provider.company()).size(14.0).weight(600.0).into(),
        tag(auth_label, Role::Text3),
        spacer().into(),
    ];
    if can_probe {
        header.push(
            button(if loading { "Probing…" } else { "Probe limits" })
                .icon(Icon::RefreshCw)
                .toolbar()
                .enabled(!loading)
                .on_press(Msg::UsageRefresh)
                .into(),
        );
    }
    if let Some(u) = url {
        header.push(button("Manage usage ↗").toolbar().on_press(Msg::OpenLink(u.to_owned())).tooltip(u).into());
    }

    panel(
        column![
            row_of(header).spacing(8.0).align(Align::Center).width(Fill),
            text(detail).size(12.5).role(Role::Text2).wrap().line_height(1.45),
        ]
        .spacing(8.0)
        .width(Fill),
    )
}

// ---------------------------------------------------------------------------
// Palette & scoping helpers for Tokens / Est. Cost tabs
// ---------------------------------------------------------------------------

/// Consistent semantic color slots for top models across charts, legends, and rows.
const MODEL_ROLE_SLOTS: [Role; MAX_MODEL_SERIES] = [
    Role::Accent,
    Role::Violet,
    Role::Success,
    Role::Cyan,
    Role::Warning,
];

fn role_code(role: Role) -> u8 {
    match role {
        Role::Accent => 1,
        Role::Violet => 2,
        Role::Success => 3,
        Role::Cyan => 4,
        Role::Warning => 5,
        _ => 0,
    }
}

fn code_role(code: u8) -> Role {
    match code {
        1 => Role::Accent,
        2 => Role::Violet,
        3 => Role::Success,
        4 => Role::Cyan,
        5 => Role::Warning,
        _ => Role::Text3,
    }
}

/// Ordered series palette built from metered models in `report.by_model`.
struct ModelPalette {
    entries: Vec<(Option<CloudProvider>, String, Role)>,
}

impl ModelPalette {
    fn from_report(report: &UsageReport) -> Self {
        let entries = report
            .by_model
            .iter()
            .filter(|m| m.totals.turns > 0)
            .take(MAX_MODEL_SERIES)
            .enumerate()
            .map(|(i, m)| (m.provider, m.model.clone(), MODEL_ROLE_SLOTS[i]))
            .collect();
        Self { entries }
    }

    fn role_for(&self, provider: Option<CloudProvider>, model: &str) -> Role {
        self.entries
            .iter()
            .find(|(p, m, _)| *p == provider && m == model)
            .map(|(_, _, r)| *r)
            .unwrap_or(Role::Text3)
    }

    fn slot_index(&self, provider: Option<CloudProvider>, model: &str) -> usize {
        self.entries
            .iter()
            .position(|(p, m, _)| *p == provider && m == model)
            .unwrap_or(self.entries.len())
    }
}

fn active_model_row<'a>(
    report: &'a UsageReport,
    selected: Option<&(Option<CloudProvider>, String)>,
) -> Option<&'a ModelUsageRow> {
    let (prov, name) = selected?;
    report.by_model.iter().find(|m| m.provider == *prov && m.model == *name)
}

fn scoped_buckets(
    report: &UsageReport,
    selected: Option<&(Option<CloudProvider>, String)>,
) -> Vec<UsageBucket> {
    let Some((prov, name)) = selected else {
        return report.buckets.clone();
    };
    report
        .buckets
        .iter()
        .map(|b| {
            let matching: Vec<BucketModelSlice> = b
                .by_model
                .iter()
                .filter(|s| s.provider == *prov && s.model == *name)
                .cloned()
                .collect();
            let mut prompt_tokens = 0u64;
            let mut cached_tokens = 0u64;
            let mut completion_tokens = 0u64;
            let mut turns = 0u64;
            let mut estimated_cost_usd = 0.0f64;
            for s in &matching {
                prompt_tokens = prompt_tokens.saturating_add(s.prompt_tokens);
                cached_tokens = cached_tokens.saturating_add(s.cached_tokens);
                completion_tokens = completion_tokens.saturating_add(s.completion_tokens);
                turns = turns.saturating_add(s.turns);
                estimated_cost_usd += s.estimated_cost_usd;
            }
            UsageBucket {
                start_secs: b.start_secs,
                label: b.label.clone(),
                prompt_tokens,
                cached_tokens,
                completion_tokens,
                turns,
                estimated_cost_usd,
                by_model: matching,
            }
        })
        .collect()
}

fn scoped_sessions<'a>(
    report: &'a UsageReport,
    selected: Option<&(Option<CloudProvider>, String)>,
) -> Vec<&'a SessionUsageRow> {
    match selected {
        None => report.top_sessions.iter().collect(),
        Some((prov, name)) => report
            .top_sessions
            .iter()
            .filter(|s| {
                if !s.models.is_empty() {
                    s.models.iter().any(|m| m == name)
                } else {
                    s.primary_provider == *prov && s.primary_model == *name
                }
            })
            .collect(),
    }
}

fn filter_banner(row_m: &ModelUsageRow, palette: &ModelPalette) -> Element<Msg> {
    let role = palette.role_for(row_m.provider, &row_m.model);
    let summary = if row_m.totals.turns > 0 {
        format!(
            "{} · {} tokens",
            plural(row_m.totals.turns, "turn", "turns"),
            format_tokens(row_m.totals.total_tokens()),
        )
    } else {
        format!("{} (token counts not reported)", plural(row_m.unmetered_turns, "turn", "turns"))
    };
    container(
        row![
            swatch(role, 8.0),
            brand_icon(Brand::from_provider(row_m.provider), 14.0, false),
            text(format!("Filtered to {}", row_m.display_name())).size(12.5).weight(600.0),
            text(summary).mono().size(11.5).role(Role::Text3),
            spacer(),
            button("Show all models")
                .icon(Icon::X)
                .toolbar()
                .on_press(Msg::UsageSelectModel(None))
                .id("usage-clear-model-filter"),
        ]
        .spacing(8.0)
        .align(Align::Center)
        .width(Fill),
    )
    .padding([8.0, 12.0])
    .fill(Tone::Chrome)
    .border(Edge::Line)
    .width(Fill)
    .into()
}

// ---------------------------------------------------------------------------
// Tokens tab
// ---------------------------------------------------------------------------

fn tokens_view(app: &Tasuke) -> Vec<Element<Msg>> {
    let up = &app.usage_panel;
    let Some(report) = &up.report else {
        return vec![loading_or_empty(up.loading, up.range)];
    };
    if report.totals.turns == 0 {
        if report.unmetered_turns > 0 {
            let palette = ModelPalette::from_report(report);
            let banner = panel(note(
                Icon::Info,
                Role::Accent,
                format!(
                    "{} completed in the last {}, but token counts were not reported by the harness for those turns.",
                    plural(report.unmetered_turns, "turn", "turns"),
                    report.range.label(),
                ),
            ));
            return vec![banner, model_tokens_table(report, &palette, up.selected_model.as_ref(), now_secs(app))];
        }
        return vec![loading_or_empty(false, up.range)];
    }

    let now = now_secs(app);
    let palette = ModelPalette::from_report(report);
    let filtered_row = active_model_row(report, up.selected_model.as_ref());
    let t: &UsageTotals = filtered_row.map_or(&report.totals, |m| &m.totals);
    let sessions_count = filtered_row.map_or(report.total_sessions, |m| m.sessions);
    let buckets = scoped_buckets(report, up.selected_model.as_ref());
    let sessions = scoped_sessions(report, up.selected_model.as_ref());

    let mut out: Vec<Element<Msg>> = Vec::new();
    if let Some(m) = filtered_row {
        out.push(filter_banner(m, &palette));
    }

    // 1. KPI strip
    let hit = (t.cache_hit_ratio() * 100.0).round() as u64;
    let total_sub2 = {
        let mut parts: Vec<String> = Vec::new();
        if t.turns > 0 {
            parts.push(format!("{}/turn", format_tokens(t.avg_tokens_per_turn())));
        }
        if sessions_count > 0 {
            parts.push(plural(sessions_count, "conv", "convs"));
        }
        parts.join(" · ")
    };
    let input_sub2 = if t.max_prompt_tokens > 0 {
        format!("peak {} ctx", format_tokens(t.max_prompt_tokens))
    } else if t.total_tokens() > 0 {
        format!("{} of total", format_share(t.prompt_tokens, t.total_tokens()))
    } else {
        String::new()
    };
    let cached_sub2 = if t.cache_savings_usd >= 0.005 {
        format!("saved ~{}", format_usd(t.cache_savings_usd))
    } else if t.cache_write_tokens > 0 {
        format!("{} cache write", format_tokens(t.cache_write_tokens))
    } else if t.prompt_tokens > 0 {
        format!("of {} input", format_tokens(t.prompt_tokens))
    } else {
        String::new()
    };
    let output_sub2 = {
        let mut parts: Vec<String> = Vec::new();
        if t.turns > 0 {
            parts.push(format!("{}/turn", format_tokens(t.avg_output_per_turn())));
        }
        if t.llm_seconds >= 1.0 {
            parts.push(format_duration_secs(t.llm_seconds));
        }
        parts.join(" · ")
    };

    let kpis = row![
        kpi_card(
            "Total tokens",
            format_tokens(t.total_tokens()),
            format!("{} · {} req", plural(t.turns, "turn", "turns"), t.requests),
            total_sub2,
            Role::Text,
        ),
        kpi_card(
            "Input",
            format_tokens(t.prompt_tokens),
            format!("{} fresh", format_tokens(t.fresh_prompt_tokens())),
            input_sub2,
            Role::Accent,
        ),
        kpi_card(
            "Cached",
            format_tokens(t.cached_tokens),
            format!("{hit}% cache hit"),
            cached_sub2,
            Role::Cyan,
        ),
        kpi_card(
            "Output",
            format_tokens(t.completion_tokens),
            plural(t.tool_calls, "tool call", "tool calls"),
            output_sub2,
            Role::Violet,
        ),
    ]
    .spacing(10.0)
    .width(Fill);
    out.push(kpis.into());

    // 2. Interactive stacked Token Activity chart
    let has_bucket_models = buckets.iter().any(|b| !b.by_model.is_empty());
    let effective_mode = if filtered_row.is_some() || !has_bucket_models {
        UsageChartMode::ByType
    } else {
        up.chart_mode
    };
    let chart_title = match filtered_row {
        Some(m) => format!("Token activity · {} · {}", report.range.label(), m.display_name()),
        None => format!("Token activity · {}", report.range.label()),
    };
    let mut chart_header = row![
        text(chart_title).mono().size(10.5).letter_spacing(0.8).caps().role(Role::Text3),
        spacer(),
    ]
    .spacing(10.0)
    .align(Align::Center)
    .width(Fill);
    if filtered_row.is_none() && has_bucket_models {
        chart_header = chart_header.push(
            segmented(TOKEN_CHART_MODES, Some(up.chart_mode.index()))
                .on_select(|i| Msg::UsageChartMode(UsageChartMode::from_index(i)))
                .id("usage-chart-mode"),
        );
    }

    let legend = if effective_mode == UsageChartMode::ByModel {
        model_chart_legend(report, &palette, false)
    } else {
        chart_legend(&[(Role::Cyan, "Cached"), (Role::Accent, "Fresh"), (Role::Violet, "Output")])
    };

    let selected_bucket = up.selected_bucket.filter(|&i| i < buckets.len());
    let chart_body = token_chart(&buckets, effective_mode, &palette, selected_bucket);
    let axis = bucket_axis_labels(&buckets, report.range);
    let inspector = bucket_detail_strip(&buckets, selected_bucket, &palette, false, report.range);

    out.push(panel(
        column![chart_header, legend, chart_body, axis, inspector]
            .spacing(8.0)
            .width(Fill),
    ));

    // 3. Detailed By Model breakdown (always shows all models so you can click between them)
    out.push(model_tokens_table(report, &palette, up.selected_model.as_ref(), now));

    // 4. Top conversations table
    if !sessions.is_empty() {
        out.push(top_sessions_card(app, &sessions, &palette, false, now));
    }

    out
}

// ---------------------------------------------------------------------------
// Est. Cost tab
// ---------------------------------------------------------------------------

fn cost_view(app: &Tasuke) -> Vec<Element<Msg>> {
    let up = &app.usage_panel;
    let disclaimer = panel(note(
        Icon::Info,
        Role::Accent,
        "API-equivalent estimates calculated from public per-token rates. Subscription plans (Claude, ChatGPT, Antigravity) are billed separately, and local models always cost $0.",
    ));
    let Some(report) = &up.report else {
        return vec![disclaimer, loading_or_empty(up.loading, up.range)];
    };
    if report.totals.turns == 0 {
        return vec![disclaimer, loading_or_empty(false, up.range)];
    }

    let now = now_secs(app);
    let palette = ModelPalette::from_report(report);
    let filtered_row = active_model_row(report, up.selected_model.as_ref());
    let t: &UsageTotals = filtered_row.map_or(&report.totals, |m| &m.totals);
    let buckets = scoped_buckets(report, up.selected_model.as_ref());
    let sessions = scoped_sessions(report, up.selected_model.as_ref());

    let (cloud_turns, local_turns, cloud_tokens, local_tokens) = match filtered_row {
        Some(m) if m.is_local() => (0, m.totals.turns, 0, m.totals.total_tokens()),
        Some(m) => (m.totals.turns, 0, m.totals.total_tokens(), 0),
        None => {
            let ct: u64 = report.by_model.iter().filter(|m| !m.is_local()).map(|m| m.totals.total_tokens()).sum();
            let lt: u64 = report.by_model.iter().filter(|m| m.is_local()).map(|m| m.totals.total_tokens()).sum();
            (report.cloud_turns, report.local_turns, ct, lt)
        }
    };

    let mut out: Vec<Element<Msg>> = vec![disclaimer];
    if let Some(m) = filtered_row {
        out.push(filter_banner(m, &palette));
    }

    let avg_cloud_turn = if cloud_turns > 0 {
        format!("avg {} / cloud turn", format_usd(t.estimated_cost_usd / cloud_turns as f64))
    } else {
        "no cloud turns".to_owned()
    };
    let uncached_equiv = t.estimated_cost_usd + t.cache_savings_usd;
    let savings_pct = if uncached_equiv > 1e-6 && t.cache_savings_usd > 0.0 {
        format!("{}% off uncached", ((t.cache_savings_usd / uncached_equiv) * 100.0).round() as u64)
    } else {
        String::new()
    };

    let kpis = row![
        kpi_card(
            "Est. API-equiv",
            format_usd(t.estimated_cost_usd),
            format!("last {}", report.range.label()),
            avg_cloud_turn,
            Role::Text,
        ),
        kpi_card(
            "Cache savings",
            format_usd(t.cache_savings_usd),
            format!("{} cached", format_tokens(t.cached_tokens)),
            savings_pct,
            Role::Success,
        ),
        kpi_card(
            "Cloud turns",
            cloud_turns.to_string(),
            "metered at list rate".into(),
            if cloud_tokens > 0 { format!("{} tokens", format_tokens(cloud_tokens)) } else { String::new() },
            Role::Accent,
        ),
        kpi_card(
            "Local turns",
            local_turns.to_string(),
            "$0 on your GPU".into(),
            if local_tokens > 0 { format!("{} tokens", format_tokens(local_tokens)) } else { String::new() },
            Role::Success,
        ),
    ]
    .spacing(10.0)
    .width(Fill);
    out.push(kpis.into());

    let has_bucket_models = buckets.iter().any(|b| b.by_model.iter().any(|s| s.estimated_cost_usd > 0.0));
    let effective_mode = if filtered_row.is_some() || !has_bucket_models {
        UsageChartMode::ByType
    } else {
        up.chart_mode
    };
    let chart_title = match filtered_row {
        Some(m) => format!("Estimated spend · {} · {}", report.range.label(), m.display_name()),
        None => format!("Estimated spend · {}", report.range.label()),
    };
    let mut chart_header = row![
        text(chart_title).mono().size(10.5).letter_spacing(0.8).caps().role(Role::Text3),
        spacer(),
    ]
    .spacing(10.0)
    .align(Align::Center)
    .width(Fill);
    if filtered_row.is_none() && has_bucket_models {
        chart_header = chart_header.push(
            segmented(COST_CHART_MODES, Some(up.chart_mode.index()))
                .on_select(|i| Msg::UsageChartMode(UsageChartMode::from_index(i)))
                .id("usage-cost-chart-mode"),
        );
    }

    let mut chart_col = column![chart_header].spacing(8.0).width(Fill);
    if effective_mode == UsageChartMode::ByModel {
        chart_col = chart_col.push(model_chart_legend(report, &palette, true));
    }
    let selected_bucket = up.selected_bucket.filter(|&i| i < buckets.len());
    chart_col = chart_col
        .push(cost_chart(&buckets, effective_mode, &palette, selected_bucket))
        .push(bucket_axis_labels(&buckets, report.range))
        .push(bucket_detail_strip(&buckets, selected_bucket, &palette, true, report.range));

    out.push(panel(chart_col));
    out.push(model_cost_table(report, &palette, up.selected_model.as_ref()));

    if !sessions.is_empty() {
        let mut by_cost = sessions;
        by_cost.sort_by(|a, b| {
            b.totals
                .estimated_cost_usd
                .total_cmp(&a.totals.estimated_cost_usd)
                .then_with(|| b.totals.total_tokens().cmp(&a.totals.total_tokens()))
        });
        out.push(top_sessions_card(app, &by_cost, &palette, true, now));
    }

    out
}

// ---------------------------------------------------------------------------
// Shared cards, KPIs, and legends
// ---------------------------------------------------------------------------

fn now_secs(app: &Tasuke) -> u64 {
    (app.now() / 1000).max(0) as u64
}

fn loading_or_empty(loading: bool, range: UsageRange) -> Element<Msg> {
    if loading {
        return panel(
            column![
                text("Scanning conversation usage…").size(13.0).role(Role::Text2),
                progress_indeterminate().width(220.0),
            ]
            .spacing(10.0)
            .align(Align::Center)
            .width(Fill),
        );
    }
    panel(
        column![
            text(format!("No token usage recorded in the last {}.", range.label())).size(13.5).weight(600.0),
            text("Start a conversation or try a wider timeframe (30d / 90d) to see historical token counts and API-equivalent estimates.")
                .size(12.5)
                .role(Role::Text2)
                .wrap()
                .line_height(1.45),
        ]
        .spacing(6.0)
        .width(Fill),
    )
}

fn kpi_card(title: &str, value: String, sub: String, sub2: String, value_role: Role) -> Element<Msg> {
    let mut col = column![
        text(title.to_owned()).mono().size(10.0).letter_spacing(0.8).caps().role(Role::Text3),
        text(value).mono().size(18.0).weight(700.0).role(value_role),
        text(sub).size(11.0).role(Role::Text2),
    ]
    .spacing(3.0)
    .width(Fill);
    if !sub2.is_empty() {
        col = col.push(text(sub2).mono().size(10.5).role(Role::Text3));
    }
    container(col)
        .padding([11.0, 12.0])
        .fill(Tone::Chrome)
        .border(Edge::Line)
        .bevel()
        .width(Fill)
        .into()
}

fn swatch(role: Role, size: f64) -> Element<Msg> {
    canvas(role_code(role), |c, r, &k, theme| {
        c.fill_rect(r, theme.role(code_role(k)));
    })
    .width(size)
    .height(size)
    .into()
}

fn chart_legend(items: &[(Role, &str)]) -> Element<Msg> {
    let chips: Vec<Element<Msg>> = items
        .iter()
        .map(|&(role, label)| {
            row![swatch(role, 8.0), text(label.to_owned()).size(11.0).role(Role::Text3)]
                .spacing(5.0)
                .align(Align::Center)
                .into()
        })
        .collect();
    row_of(chips).spacing(12.0).align(Align::Center).into()
}

fn model_chart_legend(report: &UsageReport, palette: &ModelPalette, cost_mode: bool) -> Element<Msg> {
    let metered: Vec<&ModelUsageRow> = report.by_model.iter().filter(|m| m.totals.turns > 0).collect();
    let total_tokens = report.totals.total_tokens().max(1);
    let total_cost = report.totals.estimated_cost_usd;

    let mut chips: Vec<Element<Msg>> = Vec::new();
    for m in metered.iter().take(MAX_MODEL_SERIES) {
        if cost_mode && m.totals.estimated_cost_usd <= 0.0 {
            continue;
        }
        let role = palette.role_for(m.provider, &m.model);
        let share = if cost_mode && total_cost > 0.0 {
            format_share_f64(m.totals.estimated_cost_usd, total_cost)
        } else {
            format_share(m.totals.total_tokens(), total_tokens)
        };
        chips.push(
            row![
                swatch(role, 8.0),
                text(format!("{} {}", m.display_name(), share)).size(11.0).role(Role::Text2),
            ]
            .spacing(5.0)
            .align(Align::Center)
            .into(),
        );
    }
    if metered.len() > MAX_MODEL_SERIES {
        let other_share = if cost_mode && total_cost > 0.0 {
            let other: f64 = metered[MAX_MODEL_SERIES..].iter().map(|m| m.totals.estimated_cost_usd).sum();
            if other > 0.0 { Some(format_share_f64(other, total_cost)) } else { None }
        } else {
            let other: u64 = metered[MAX_MODEL_SERIES..].iter().map(|m| m.totals.total_tokens()).sum();
            (other > 0).then(|| format_share(other, total_tokens))
        };
        if let Some(sh) = other_share {
            chips.push(
                row![swatch(Role::Text3, 8.0), text(format!("Other {sh}")).size(11.0).role(Role::Text3)]
                    .spacing(5.0)
                    .align(Align::Center)
                    .into(),
            );
        }
    }
    if chips.is_empty() {
        return space(0.0);
    }
    row_of(chips).spacing(12.0).align(Align::Center).into()
}

// ---------------------------------------------------------------------------
// Interactive stacked charts with Y-axis, hover tooltips, and click-to-inspect
// ---------------------------------------------------------------------------

#[derive(Hash)]
struct StackedBarChartShape {
    /// Per-bucket segments `(permille_of_max, role_code)` drawn bottom-to-top.
    bars: Vec<Vec<(u16, u8)>>,
    selected: Option<usize>,
}

fn y_axis_column(top_label: String, mid_label: String) -> Element<Msg> {
    column![
        text(top_label).mono().size(10.0).role(Role::Text3),
        spacer(),
        text(mid_label).mono().size(10.0).role(Role::Text3),
        spacer(),
        text("0").mono().size(10.0).role(Role::Text3),
    ]
    .align(Align::End)
    .width(Y_AXIS_WIDTH)
    .height(CHART_HEIGHT)
    .into()
}

fn render_stacked_chart(
    shape: StackedBarChartShape,
    tooltips: Vec<String>,
    top_label: String,
    mid_label: String,
) -> Element<Msg> {
    let chart_canvas: Element<Msg> = canvas(shape, |c, r, s, theme| {
        c.fill_rect(r, theme.sunk());

        let h_avail = (r.height() - 10.0).max(1.0);
        let y_top_guide = (r.y0 + 5.0).round();
        let y_mid_guide = (r.y0 + 5.0 + h_avail * 0.5).round();
        c.fill_rect(Rect::new(r.x0, y_top_guide, r.x1, y_top_guide + 1.0), theme.line());
        c.fill_rect(Rect::new(r.x0, y_mid_guide, r.x1, y_mid_guide + 1.0), theme.line());

        let n = s.bars.len().max(1) as f64;
        let inner_w = (r.width() - 12.0).max(1.0);
        let slot = inner_w / n;
        let gap = if slot >= 14.0 {
            (slot * 0.22).clamp(4.0, 14.0)
        } else if slot >= 6.0 {
            2.0
        } else {
            1.0
        };
        let bar_w = (slot - gap).max(1.5);

        if let Some(sel) = s.selected
            && sel < s.bars.len()
        {
            let sx0 = (r.x0 + 6.0 + sel as f64 * slot).round();
            let sx1 = (sx0 + slot).round().min(r.x1 - 1.0);
            let highlight = theme.sunk().mix(theme.role(Role::Accent), if theme.is_dark() { 0.16 } else { 0.11 });
            c.fill_rect(Rect::new(sx0, r.y0 + 1.0, sx1, r.y1 - 1.0), highlight);
            c.fill_rect(Rect::new(sx0, r.y0 + 1.0, sx1, r.y0 + 3.0), theme.role(Role::Accent));
        }

        for (i, segments) in s.bars.iter().enumerate() {
            let x0 = (r.x0 + 6.0 + i as f64 * slot + gap * 0.5).round();
            let x1 = (x0 + bar_w).round().min(r.x1 - 4.0);
            let mut y_bot = (r.y1 - 4.0).round();
            for &(pm, code) in segments {
                if pm == 0 {
                    continue;
                }
                let seg_h = (h_avail * f64::from(pm) / 1000.0).max(2.0);
                let y_top = (y_bot - seg_h).round().max(r.y0 + 4.0);
                if y_top < y_bot {
                    c.fill_rect(Rect::new(x0, y_top, x1, y_bot), theme.role(code_role(code)));
                    y_bot = y_top;
                }
            }
        }

        let line = theme.line2();
        c.fill_rect(Rect::new(r.x0, r.y0, r.x1, r.y0 + 1.0), line);
        c.fill_rect(Rect::new(r.x0, r.y1 - 1.0, r.x1, r.y1), line);
        c.fill_rect(Rect::new(r.x0, r.y0, r.x0 + 1.0, r.y1), line);
        c.fill_rect(Rect::new(r.x1 - 1.0, r.y0, r.x1, r.y1), line);
    })
    .height(CHART_HEIGHT)
    .width(Fill)
    .into();

    let hit_slots: Vec<Element<Msg>> = tooltips
        .into_iter()
        .enumerate()
        .map(|(i, tip)| {
            mouse_area(space(0.0).width(Fill).height(Fill))
                .cursor(Cursor::Pointer)
                .on_press(Msg::UsageSelectBucket(Some(i)))
                .tooltip(tip)
                .width(Fill)
                .height(Fill)
                .into()
        })
        .collect();

    let overlay: Element<Msg> = container(row_of(hit_slots).width(Fill).height(Fill))
        .padding([0.0, 6.0, 0.0, 6.0])
        .width(Fill)
        .height(CHART_HEIGHT)
        .into();

    let chart_stack: Element<Msg> = stack_of(vec![chart_canvas, overlay])
        .width(Fill)
        .height(CHART_HEIGHT)
        .into();

    row![y_axis_column(top_label, mid_label), chart_stack]
        .spacing(8.0)
        .align(Align::Center)
        .width(Fill)
        .into()
}

fn token_chart(
    buckets: &[UsageBucket],
    mode: UsageChartMode,
    palette: &ModelPalette,
    selected: Option<usize>,
) -> Element<Msg> {
    let max_tok = buckets.iter().map(UsageBucket::total_tokens).max().unwrap_or(0).max(1);
    let max_f = max_tok as f64;
    let scale = |v: u64| {
        if v == 0 {
            0
        } else {
            ((v as f64 / max_f).clamp(0.0, 1.0) * 1000.0).round().max(1.0) as u16
        }
    };

    let bars: Vec<Vec<(u16, u8)>> = buckets
        .iter()
        .map(|b| {
            if mode == UsageChartMode::ByModel && !b.by_model.is_empty() {
                // Aggregate into fixed palette slots (0..MAX_MODEL_SERIES + Other) for stable stacking.
                let mut slot_vals = [0u64; MAX_MODEL_SERIES + 1];
                for s in &b.by_model {
                    let slot = palette.slot_index(s.provider, &s.model).min(MAX_MODEL_SERIES);
                    slot_vals[slot] = slot_vals[slot].saturating_add(s.total_tokens());
                }
                let mut segs = Vec::new();
                for (idx, &val) in slot_vals.iter().enumerate() {
                    if val > 0 {
                        let role = MODEL_ROLE_SLOTS.get(idx).copied().unwrap_or(Role::Text3);
                        segs.push((scale(val), role_code(role)));
                    }
                }
                segs
            } else {
                let cached = b.cached_tokens.min(b.prompt_tokens);
                let fresh = b.prompt_tokens.saturating_sub(cached);
                let out = b.completion_tokens;
                vec![
                    (scale(cached), role_code(Role::Cyan)),
                    (scale(fresh), role_code(Role::Accent)),
                    (scale(out), role_code(Role::Violet)),
                ]
            }
        })
        .collect();

    let tooltips: Vec<String> = buckets.iter().map(|b| format_bucket_tooltip(b, false)).collect();
    render_stacked_chart(
        StackedBarChartShape { bars, selected },
        tooltips,
        format_tokens(max_tok),
        format_tokens(max_tok / 2),
    )
}

fn cost_chart(
    buckets: &[UsageBucket],
    mode: UsageChartMode,
    palette: &ModelPalette,
    selected: Option<usize>,
) -> Element<Msg> {
    let max_usd = buckets.iter().map(|b| b.estimated_cost_usd).fold(0.0, f64::max).max(0.01);
    let scale = |v: f64| {
        if v <= 0.0 {
            0
        } else {
            ((v / max_usd).clamp(0.0, 1.0) * 1000.0).round().max(1.0) as u16
        }
    };

    let bars: Vec<Vec<(u16, u8)>> = buckets
        .iter()
        .map(|b| {
            if mode == UsageChartMode::ByModel && b.by_model.iter().any(|s| s.estimated_cost_usd > 0.0) {
                let mut slot_vals = [0.0f64; MAX_MODEL_SERIES + 1];
                for s in &b.by_model {
                    if s.estimated_cost_usd > 0.0 {
                        let slot = palette.slot_index(s.provider, &s.model).min(MAX_MODEL_SERIES);
                        slot_vals[slot] += s.estimated_cost_usd;
                    }
                }
                let mut segs = Vec::new();
                for (idx, &val) in slot_vals.iter().enumerate() {
                    if val > 0.0 {
                        let role = MODEL_ROLE_SLOTS.get(idx).copied().unwrap_or(Role::Text3);
                        segs.push((scale(val), role_code(role)));
                    }
                }
                segs
            } else {
                vec![(scale(b.estimated_cost_usd), role_code(Role::Accent))]
            }
        })
        .collect();

    let tooltips: Vec<String> = buckets.iter().map(|b| format_bucket_tooltip(b, true)).collect();
    render_stacked_chart(
        StackedBarChartShape { bars, selected },
        tooltips,
        format_usd(max_usd),
        format_usd(max_usd * 0.5),
    )
}

fn format_bucket_tooltip(b: &UsageBucket, cost_mode: bool) -> String {
    let total = b.total_tokens();
    if total == 0 && b.turns == 0 {
        return format!("{}\nNo recorded usage", b.label);
    }
    let mut lines = Vec::new();
    if cost_mode {
        lines.push(format!(
            "{} · ~{} ({}, {} tokens)",
            b.label,
            format_usd(b.estimated_cost_usd),
            plural(b.turns, "turn", "turns"),
            format_tokens(total),
        ));
    } else {
        let hit = if b.prompt_tokens > 0 {
            ((b.cached_tokens as f64 / b.prompt_tokens as f64) * 100.0).round() as u64
        } else {
            0
        };
        lines.push(format!(
            "{} · {} tokens ({})",
            b.label,
            format_tokens(total),
            plural(b.turns, "turn", "turns"),
        ));
        lines.push(format!(
            "In {} ({} fresh · {} cached, {hit}%) · Out {}",
            format_tokens(b.prompt_tokens),
            format_tokens(b.fresh_prompt_tokens()),
            format_tokens(b.cached_tokens),
            format_tokens(b.completion_tokens),
        ));
    }
    for s in b.by_model.iter().take(4) {
        if cost_mode {
            let cost_s = if s.provider.is_none() { "$0.00".to_owned() } else { format!("~{}", format_usd(s.estimated_cost_usd)) };
            lines.push(format!(
                "• {}: {cost_s} · {} ({})",
                s.display_name(),
                format_tokens(s.total_tokens()),
                plural(s.turns, "turn", "turns"),
            ));
        } else {
            lines.push(format!(
                "• {}: {} ({})",
                s.display_name(),
                format_tokens(s.total_tokens()),
                plural(s.turns, "turn", "turns"),
            ));
        }
    }
    if b.by_model.len() > 4 {
        lines.push(format!("• +{} more models", b.by_model.len() - 4));
    }
    lines.push("Click bar to pin breakdown".to_owned());
    lines.join("\n")
}

fn bucket_axis_labels(buckets: &[UsageBucket], range: UsageRange) -> Element<Msg> {
    if buckets.is_empty() {
        return space(0.0);
    }
    let axis_row: Element<Msg> = if range == UsageRange::Days7 && buckets.len() <= 8 {
        // Every day gets its own centered label directly under its bar.
        let labels: Vec<Element<Msg>> = buckets
            .iter()
            .map(|b| {
                container(text(b.label.clone()).mono().size(10.0).role(Role::Text3))
                    .align_x(Align::Center)
                    .width(Fill)
                    .into()
            })
            .collect();
        container(row_of(labels).width(Fill))
            .padding([0.0, 6.0, 0.0, 6.0])
            .width(Fill)
            .into()
    } else {
        let last_idx = buckets.len() - 1;
        let indices = if buckets.len() >= 12 {
            vec![0, last_idx / 4, last_idx / 2, (last_idx * 3) / 4, last_idx]
        } else {
            vec![0, last_idx / 2, last_idx]
        };
        let mut items: Vec<Element<Msg>> = Vec::new();
        for (pos, idx) in indices.iter().enumerate() {
            if pos > 0 {
                items.push(spacer().into());
            }
            let lbl = buckets.get(*idx).map(|b| b.label.clone()).unwrap_or_default();
            items.push(text(lbl).mono().size(10.0).role(Role::Text3).into());
        }
        row_of(items).width(Fill).into()
    };

    row![space(0.0).width(Y_AXIS_WIDTH).height(1.0), axis_row]
        .spacing(8.0)
        .align(Align::Center)
        .width(Fill)
        .into()
}

fn bucket_detail_strip(
    buckets: &[UsageBucket],
    selected: Option<usize>,
    palette: &ModelPalette,
    cost_mode: bool,
    range: UsageRange,
) -> Element<Msg> {
    if let Some(idx) = selected
        && let Some(b) = buckets.get(idx)
    {
        let total = b.total_tokens();
        let hit = if b.prompt_tokens > 0 {
            ((b.cached_tokens as f64 / b.prompt_tokens as f64) * 100.0).round() as u64
        } else {
            0
        };
        let headline = if total == 0 && b.turns == 0 {
            format!("{} · No recorded usage", b.label)
        } else if cost_mode {
            format!(
                "{} · ~{} est. · {} · {} tokens",
                b.label,
                format_usd(b.estimated_cost_usd),
                plural(b.turns, "turn", "turns"),
                format_tokens(total),
            )
        } else {
            format!(
                "{} · {} tokens · {} · {} fresh · {} cached ({hit}%) · {} out",
                b.label,
                format_tokens(total),
                plural(b.turns, "turn", "turns"),
                format_tokens(b.fresh_prompt_tokens()),
                format_tokens(b.cached_tokens),
                format_tokens(b.completion_tokens),
            )
        };
        let mut col = column![
            row![
                text(headline).mono().size(11.5).weight(600.0).role(Role::Text),
                spacer(),
                button("Clear")
                    .icon(Icon::X)
                    .toolbar()
                    .on_press(Msg::UsageSelectBucket(None))
                    .id("usage-clear-bucket"),
            ]
            .spacing(8.0)
            .align(Align::Center)
            .width(Fill),
        ]
        .spacing(6.0)
        .width(Fill);

        for s in &b.by_model {
            let role = palette.role_for(s.provider, &s.model);
            let share = if cost_mode && b.estimated_cost_usd > 0.0 {
                format_share_f64(s.estimated_cost_usd, b.estimated_cost_usd)
            } else {
                format_share(s.total_tokens(), total.max(1))
            };
            let right_text = if cost_mode {
                let cost_s = if s.provider.is_none() { "$0.00".to_owned() } else { format!("~{}", format_usd(s.estimated_cost_usd)) };
                format!(
                    "{cost_s} ({share}) · {} · {}",
                    format_tokens(s.total_tokens()),
                    plural(s.turns, "turn", "turns"),
                )
            } else {
                format!(
                    "{} ({share}) · {} in · {} out · {}",
                    format_tokens(s.total_tokens()),
                    format_tokens(s.prompt_tokens),
                    format_tokens(s.completion_tokens),
                    plural(s.turns, "turn", "turns"),
                )
            };
            col = col.push(
                row![
                    swatch(role, 7.0),
                    brand_icon(Brand::from_provider(s.provider), 12.5, false),
                    text(s.display_name().to_owned()).size(11.5).weight(550.0),
                    spacer(),
                    text(right_text).mono().size(11.0).role(Role::Text2),
                ]
                .spacing(6.0)
                .align(Align::Center)
                .width(Fill),
            );
        }

        return container(col)
            .padding([8.0, 10.0])
            .fill(Tone::Chrome)
            .border(Edge::Line)
            .width(Fill)
            .into();
    }

    // Default compact summary strip when no bar is pinned.
    let unit = if range == UsageRange::Hours24 { "hr" } else { "day" };
    let unit_plural = if range == UsageRange::Hours24 { "hrs" } else { "days" };
    let active: Vec<&UsageBucket> = buckets.iter().filter(|b| b.total_tokens() > 0).collect();
    if active.is_empty() {
        return space(0.0);
    }

    let summary = if cost_mode {
        let peak = active
            .iter()
            .copied()
            .max_by(|a, b| a.estimated_cost_usd.total_cmp(&b.estimated_cost_usd));
        let sum_cost: f64 = active.iter().map(|b| b.estimated_cost_usd).sum();
        let avg_cost = sum_cost / active.len() as f64;
        if let Some(p) = peak {
            format!(
                "Peak {}: ~{} ({}) · {}/{} {unit_plural} active · Avg ~{} / active {unit} · Click a bar to inspect",
                p.label,
                format_usd(p.estimated_cost_usd),
                plural(p.turns, "turn", "turns"),
                active.len(),
                buckets.len(),
                format_usd(avg_cost),
            )
        } else {
            String::new()
        }
    } else {
        let peak = active.iter().copied().max_by_key(|b| b.total_tokens());
        let sum_tok: u64 = active.iter().map(|b| b.total_tokens()).sum();
        let avg_tok = sum_tok / active.len() as u64;
        if let Some(p) = peak {
            format!(
                "Peak {}: {} ({}) · {}/{} {unit_plural} active · Avg {} / active {unit} · Click a bar to inspect",
                p.label,
                format_tokens(p.total_tokens()),
                plural(p.turns, "turn", "turns"),
                active.len(),
                buckets.len(),
                format_tokens(avg_tok),
            )
        } else {
            String::new()
        }
    };

    if summary.is_empty() {
        return space(0.0);
    }
    text(summary).mono().size(10.5).role(Role::Text3).into()
}

// ---------------------------------------------------------------------------
// By model — Tokens tab
// ---------------------------------------------------------------------------

#[derive(Hash)]
struct ProportionStripShape {
    /// `(permille_of_total, role_code)` segments laid left-to-right.
    segments: Vec<(u16, u8)>,
}

fn proportion_strip(segments: Vec<(u16, u8)>, height: f64) -> Element<Msg> {
    canvas(ProportionStripShape { segments }, |c, r, s, theme| {
        c.fill_rect(r, theme.sunk());
        let avail_w = (r.width() - 2.0).max(0.0);
        let mut x = r.x0 + 1.0;
        let max_x = r.x1 - 1.0;
        for &(pm, code) in &s.segments {
            if pm == 0 || x >= max_x {
                continue;
            }
            let w = (avail_w * f64::from(pm) / 1000.0).max(2.0);
            let x1 = (x + w).min(max_x);
            c.fill_rect(Rect::new(x, r.y0 + 1.0, x1, r.y1 - 1.0), theme.role(code_role(code)));
            x = x1;
        }
        let line = theme.line2();
        c.fill_rect(Rect::new(r.x0, r.y0, r.x1, r.y0 + 1.0), line);
        c.fill_rect(Rect::new(r.x0, r.y1 - 1.0, r.x1, r.y1), line);
        c.fill_rect(Rect::new(r.x0, r.y0, r.x0 + 1.0, r.y1), line);
        c.fill_rect(Rect::new(r.x1 - 1.0, r.y0, r.x1, r.y1), line);
    })
    .height(height)
    .width(Fill)
    .into()
}

fn model_tokens_table(
    report: &UsageReport,
    palette: &ModelPalette,
    selected: Option<&(Option<CloudProvider>, String)>,
    now: u64,
) -> Element<Msg> {
    let metered: Vec<&ModelUsageRow> = report.by_model.iter().filter(|m| m.totals.turns > 0).collect();
    let unmetered: Vec<&ModelUsageRow> = report.by_model.iter().filter(|m| m.totals.turns == 0 && m.unmetered_turns > 0).collect();

    let total_all = report.totals.total_tokens().max(1);
    let max_model = metered.iter().map(|m| m.totals.total_tokens()).max().unwrap_or(1).max(1);
    let cloud_tok: u64 = metered.iter().filter(|m| !m.is_local()).map(|m| m.totals.total_tokens()).sum();
    let local_tok: u64 = metered.iter().filter(|m| m.is_local()).map(|m| m.totals.total_tokens()).sum();

    let split_note = if cloud_tok > 0 && local_tok > 0 {
        format!(
            "{} · Cloud {} / Local {}",
            plural(metered.len() as u64, "model", "models"),
            format_share(cloud_tok, total_all),
            format_share(local_tok, total_all),
        )
    } else if local_tok > 0 {
        format!("{} · 100% local", plural(metered.len() as u64, "model", "models"))
    } else if cloud_tok > 0 {
        format!("{} · 100% cloud", plural(metered.len() as u64, "model", "models"))
    } else {
        plural(report.by_model.len() as u64, "model", "models")
    };
    let hint = if metered.len() > 1 {
        format!("{split_note} · Click a model to filter")
    } else {
        split_note
    };

    let mut rows: Vec<Element<Msg>> = vec![
        row![
            text("By model").mono().size(10.5).letter_spacing(0.8).caps().role(Role::Text3),
            spacer(),
            text(hint).mono().size(10.5).role(Role::Text3),
        ]
        .align(Align::Center)
        .width(Fill)
        .into(),
    ];

    // Overall model-mix proportion strip when multiple metered models exist.
    if metered.len() > 1 {
        let segs: Vec<(u16, u8)> = metered
            .iter()
            .map(|m| {
                let pm = ((m.totals.total_tokens() as f64 / total_all as f64) * 1000.0).round().max(1.0) as u16;
                (pm, role_code(palette.role_for(m.provider, &m.model)))
            })
            .collect();
        rows.push(proportion_strip(segs, 8.0));
    }

    for (idx, m) in metered.iter().enumerate() {
        let is_selected = selected.is_some_and(|(p, name)| *p == m.provider && *name == m.model);
        rows.push(model_token_row(m, max_model, total_all, palette, is_selected, now, idx));
    }

    if !unmetered.is_empty() {
        if !metered.is_empty() {
            rows.push(divider().into());
        }
        rows.push(
            text("Models without reported token counts")
                .mono()
                .size(10.0)
                .letter_spacing(0.7)
                .caps()
                .role(Role::Text3)
                .into(),
        );
        for m in unmetered {
            rows.push(unmetered_model_row(m, now));
        }
    }

    panel(column_of(rows).spacing(10.0).width(Fill))
}

fn model_token_row(
    m: &ModelUsageRow,
    max_tokens: u64,
    total_all: u64,
    palette: &ModelPalette,
    is_selected: bool,
    now: u64,
    idx: usize,
) -> Element<Msg> {
    let t = &m.totals;
    let total = t.total_tokens();
    let hit = (t.cache_hit_ratio() * 100.0).round() as u64;
    let share = format_share(total, total_all);
    let model_role = palette.role_for(m.provider, &m.model);

    let mut left: Vec<Element<Msg>> = vec![
        swatch(model_role, 8.0),
        brand_icon(Brand::from_provider(m.provider), 14.0, false),
        text(m.display_name().to_owned()).size(13.0).weight(600.0).into(),
    ];
    if m.is_local() {
        left.push(tag("Local", Role::Success));
        for host in &m.hosts {
            left.push(tag(&format!("via {host}"), Role::Accent));
        }
    } else if let Some(p) = m.provider {
        left.push(tag(p.company(), Role::Text3));
    }
    left.push(tag(&share, Role::Text2));
    if is_selected {
        left.push(tag("Filtered", Role::Accent));
    }

    let mut right: Vec<Element<Msg>> = vec![
        text(format!("{} tokens", format_tokens(total))).mono().size(12.5).weight(700.0).into(),
    ];
    if !m.is_local() && m.pricing_known && t.estimated_cost_usd > 0.0 {
        right.push(text(format!("· ~{}", format_usd(t.estimated_cost_usd))).mono().size(11.5).role(Role::Text2).into());
    }

    // Proportional stacked composition bar (relative to max_tokens): Cached | Fresh | Output.
    let scale = |v: u64| {
        if v == 0 {
            0
        } else {
            ((v as f64 / max_tokens.max(1) as f64).clamp(0.0, 1.0) * 1000.0).round().max(1.0) as u16
        }
    };
    let cached = t.cached_tokens.min(t.prompt_tokens);
    let fresh = t.prompt_tokens.saturating_sub(cached);
    let comp_bar = proportion_strip(
        vec![
            (scale(cached), role_code(Role::Cyan)),
            (scale(fresh), role_code(Role::Accent)),
            (scale(t.completion_tokens), role_code(Role::Violet)),
        ],
        7.0,
    );

    // Line A: Token composition & context depth
    let mut tok_parts: Vec<String> = vec![
        format!("In {} ({} fresh · {} cached, {hit}%)", format_tokens(t.prompt_tokens), format_tokens(fresh), format_tokens(cached)),
        format!("Out {}", format_tokens(t.completion_tokens)),
    ];
    if t.cache_write_tokens > 0 {
        tok_parts.push(format!("{} cache write", format_tokens(t.cache_write_tokens)));
    }
    if t.turns > 0 {
        tok_parts.push(format!("Avg {} / turn", format_tokens(t.avg_tokens_per_turn())));
    }
    if t.max_prompt_tokens > 0 {
        tok_parts.push(format!("Peak {} ctx", format_tokens(t.max_prompt_tokens)));
    }

    // Line B: Turns, requests, tools, sessions, speed & recency
    let mut act_parts: Vec<String> = vec![plural(t.turns, "turn", "turns")];
    if t.requests > 0 {
        act_parts.push(format!("{} req", t.requests));
    }
    if t.tool_calls > 0 {
        act_parts.push(plural(t.tool_calls, "tool", "tools"));
    }
    if m.sessions > 0 {
        act_parts.push(plural(m.sessions, "conv", "convs"));
    }
    if t.delegated_turns > 0 {
        act_parts.push(format!("{} subagent", t.delegated_turns));
    }
    if let Some(tps) = m.avg_decode_tps {
        act_parts.push(format!("~{:.0} tok/s", tps));
    }
    if t.llm_seconds >= 1.0 {
        act_parts.push(format_duration_secs(t.llm_seconds));
    }
    if m.unmetered_turns > 0 {
        act_parts.push(format!("+{} unmetered", m.unmetered_turns));
    }
    if m.last_used_at > 0 && now >= m.last_used_at {
        act_parts.push(format!("last {}", format_age(m.last_used_at, now)));
    }

    let body = column![
        row![
            row_of(left).spacing(6.0).align(Align::Center),
            spacer(),
            row_of(right).spacing(6.0).align(Align::Center),
        ]
        .align(Align::Center)
        .width(Fill),
        comp_bar,
        text(tok_parts.join(" · ")).mono().size(11.0).role(Role::Text2).wrap(),
        text(act_parts.join(" · ")).mono().size(10.5).role(Role::Text3).wrap(),
    ]
    .spacing(4.0)
    .width(Fill);

    let card = if is_selected {
        container(body).padding([8.0, 10.0]).fill(Tone::Chrome).border(Edge::Line).width(Fill)
    } else {
        container(body).padding([6.0, 8.0]).width(Fill)
    };

    let tip = if m.is_legacy_unnamed_local() {
        "Recorded before Tasuke logged local model names per turn.\nClick to filter charts & conversations to this model."
    } else if is_selected {
        "Click to clear model filter"
    } else {
        "Click to filter charts & conversations to this model"
    };

    mouse_area(card)
        .cursor(Cursor::Pointer)
        .on_press(Msg::UsageSelectModel(Some((m.provider, m.model.clone()))))
        .tooltip(tip)
        .id(format!("usage-model-row-{idx}"))
        .width(Fill)
        .into()
}

fn unmetered_model_row(m: &ModelUsageRow, now: u64) -> Element<Msg> {
    let mut left: Vec<Element<Msg>> = vec![
        brand_icon(Brand::from_provider(m.provider), 13.5, false),
        text(m.display_name().to_owned()).size(12.0).weight(550.0).role(Role::Text2).into(),
    ];
    if m.is_local() {
        left.push(tag("Local", Role::Text3));
    } else if let Some(p) = m.provider {
        left.push(tag(p.company(), Role::Text3));
    }
    let mut meta = vec![
        plural(m.unmetered_turns, "turn", "turns"),
        "token counts not reported".to_owned(),
    ];
    if m.last_used_at > 0 && now >= m.last_used_at {
        meta.push(format!("last {}", format_age(m.last_used_at, now)));
    }
    container(
        row![
            row_of(left).spacing(6.0).align(Align::Center),
            spacer(),
            text(meta.join(" · ")).mono().size(11.0).role(Role::Text3),
        ]
        .align(Align::Center)
        .width(Fill),
    )
    .padding([3.0, 8.0])
    .tooltip("Completed turns whose harness or older session log did not include token counts.")
    .width(Fill)
    .into()
}

// ---------------------------------------------------------------------------
// By model — Est. Cost tab
// ---------------------------------------------------------------------------

fn model_cost_table(
    report: &UsageReport,
    palette: &ModelPalette,
    selected: Option<&(Option<CloudProvider>, String)>,
) -> Element<Msg> {
    let mut sorted: Vec<&ModelUsageRow> = report.by_model.iter().filter(|m| m.totals.turns > 0).collect();
    sorted.sort_by(|a, b| {
        b.totals
            .estimated_cost_usd
            .total_cmp(&a.totals.estimated_cost_usd)
            .then_with(|| b.totals.total_tokens().cmp(&a.totals.total_tokens()))
    });

    let total_cost = report.totals.estimated_cost_usd;
    let max_cost = sorted.iter().map(|m| m.totals.estimated_cost_usd).fold(0.0, f64::max).max(1e-9);

    let mut rows: Vec<Element<Msg>> = vec![
        row![
            text("Estimated API-equivalent cost by model")
                .mono()
                .size(10.5)
                .letter_spacing(0.8)
                .caps()
                .role(Role::Text3),
            spacer(),
            text(if sorted.len() > 1 { "Click a model to filter" } else { "" })
                .mono()
                .size(10.5)
                .role(Role::Text3),
        ]
        .align(Align::Center)
        .width(Fill)
        .into(),
    ];

    for (idx, m) in sorted.iter().enumerate() {
        let is_selected = selected.is_some_and(|(p, name)| *p == m.provider && *name == m.model);
        let role = palette.role_for(m.provider, &m.model);
        let mut left: Vec<Element<Msg>> = vec![
            swatch(role, 8.0),
            brand_icon(Brand::from_provider(m.provider), 14.0, false),
            text(m.display_name().to_owned()).size(13.0).weight(600.0).into(),
        ];
        if m.is_local() {
            left.push(tag("Local", Role::Success));
            for host in &m.hosts {
                left.push(tag(&format!("via {host}"), Role::Accent));
            }
        } else if let Some(p) = m.provider {
            left.push(tag(p.company(), Role::Text3));
        }
        if !m.is_local() && total_cost > 0.0 && m.totals.estimated_cost_usd > 0.0 {
            left.push(tag(&format_share_f64(m.totals.estimated_cost_usd, total_cost), Role::Text2));
        }
        if is_selected {
            left.push(tag("Filtered", Role::Accent));
        }

        let cost_label = if m.is_local() {
            "$0.00".to_owned()
        } else if m.pricing_known {
            format!("~{}", format_usd(m.totals.estimated_cost_usd))
        } else {
            "—".to_owned()
        };

        let detail = if m.is_local() {
            let where_ran = if m.hosts.is_empty() {
                "on your hardware".to_owned()
            } else {
                format!("via {}", m.hosts.join(", "))
            };
            format!(
                "{} · {} tokens · $0.00 {where_ran}",
                plural(m.totals.turns, "turn", "turns"),
                format_tokens(m.totals.total_tokens()),
            )
        } else if let Some(bd) = estimate_cost_breakdown_usd(
            m.provider,
            &m.model,
            m.totals.prompt_tokens,
            m.totals.cached_tokens,
            m.totals.cache_write_tokens,
            m.totals.completion_tokens,
        ) {
            let mut parts = vec![
                format!("Input {}", format_usd(bd.fresh_input_usd)),
                format!("Cache {}", format_usd(bd.cached_input_usd + bd.cache_write_usd)),
                format!("Output {}", format_usd(bd.output_usd)),
            ];
            if bd.cache_savings_usd >= 0.005 {
                parts.push(format!("saved ~{}", format_usd(bd.cache_savings_usd)));
            }
            parts.push(format!("{} tokens", format_tokens(m.totals.total_tokens())));
            if let Some(rates) = reference_rates(m.provider, &m.model) {
                parts.push(format!("list {}", format_rate_pair(rates)));
            }
            parts.join(" · ")
        } else {
            format!(
                "{} · {} tokens · list rate unavailable",
                plural(m.totals.turns, "turn", "turns"),
                format_tokens(m.totals.total_tokens()),
            )
        };

        let bar_share = if m.is_local() || total_cost <= 0.0 {
            0.0
        } else {
            (m.totals.estimated_cost_usd / max_cost).clamp(0.0, 1.0) as f32
        };

        let mut col = column![
            row![
                row_of(left).spacing(6.0).align(Align::Center),
                spacer(),
                text(cost_label)
                    .mono()
                    .size(13.0)
                    .weight(700.0)
                    .role(if m.is_local() { Role::Success } else { Role::Text }),
            ]
            .spacing(10.0)
            .align(Align::Center)
            .width(Fill),
        ]
        .spacing(4.0)
        .width(Fill);

        if bar_share > 0.0 {
            col = col.push(limit_bar(bar_share, role));
        }
        col = col.push(text(detail).mono().size(11.0).role(Role::Text3).wrap());

        let card = if is_selected {
            container(col).padding([8.0, 10.0]).fill(Tone::Chrome).border(Edge::Line).width(Fill)
        } else {
            container(col).padding([6.0, 8.0]).width(Fill)
        };

        rows.push(
            mouse_area(card)
                .cursor(Cursor::Pointer)
                .on_press(Msg::UsageSelectModel(Some((m.provider, m.model.clone()))))
                .tooltip(if is_selected { "Click to clear model filter" } else { "Click to filter to this model" })
                .id(format!("usage-cost-model-row-{idx}"))
                .width(Fill)
                .into(),
        );
    }

    panel(column_of(rows).spacing(10.0).width(Fill))
}

// ---------------------------------------------------------------------------
// Top conversations table
// ---------------------------------------------------------------------------

fn top_sessions_card(
    app: &Tasuke,
    sessions: &[&SessionUsageRow],
    palette: &ModelPalette,
    cost_mode: bool,
    now: u64,
) -> Element<Msg> {
    let expanded = app.usage_panel.show_all_sessions;
    let visible_len = if expanded { sessions.len() } else { sessions.len().min(INITIAL_SESSIONS_SHOWN) };
    let title = if cost_mode { "Top conversations by est. cost" } else { "Top conversations" };
    let count_note = if sessions.len() > INITIAL_SESSIONS_SHOWN && !expanded {
        format!("Showing top {visible_len} of {}", sessions.len())
    } else {
        plural(sessions.len() as u64, "conversation", "conversations")
    };

    let mut header = row![
        text(title).mono().size(10.5).letter_spacing(0.8).caps().role(Role::Text3),
        spacer(),
        text(count_note).mono().size(10.5).role(Role::Text3),
    ]
    .spacing(8.0)
    .align(Align::Center)
    .width(Fill);

    if sessions.len() > INITIAL_SESSIONS_SHOWN {
        header = header.push(
            button(if expanded { "Show fewer".to_owned() } else { format!("Show all {}", sessions.len()) })
                .toolbar()
                .on_press(Msg::UsageToggleSessions)
                .id("usage-toggle-sessions"),
        );
    }

    let mut rows: Vec<Element<Msg>> = vec![header.into()];
    let max_tok = sessions.iter().map(|s| s.totals.total_tokens()).max().unwrap_or(1).max(1);

    for (idx, s) in sessions.iter().take(visible_len).enumerate() {
        if idx > 0 {
            rows.push(divider().into());
        }
        rows.push(session_usage_row(app, s, max_tok, palette, cost_mode, now, idx));
    }

    panel(column_of(rows).spacing(8.0).width(Fill))
}

fn session_usage_row(
    app: &Tasuke,
    s: &SessionUsageRow,
    max_tok: u64,
    palette: &ModelPalette,
    cost_mode: bool,
    now: u64,
    idx: usize,
) -> Element<Msg> {
    let can_open = !s.delegated
        && (app.usage_panel.machine.is_some() || app.local_conv_for_session(&s.session_id).is_some());
    let role = palette.role_for(s.primary_provider, &s.primary_model);

    let mut left_top: Vec<Element<Msg>> = vec![
        swatch(role, 7.0),
        brand_icon(Brand::from_provider(s.primary_provider), 13.5, false),
        text(s.title.clone()).size(12.5).weight(550.0).max_lines(1).into(),
    ];
    if let Some(proj) = &s.project {
        left_top.push(tag(proj, Role::Text3));
    }
    if s.delegated {
        left_top.push(tag("Subagent", Role::Violet));
    }

    let model_badge = if s.models.len() > 1 {
        format!("{} +{}", s.primary_display_model(), s.models.len() - 1)
    } else {
        s.primary_display_model().to_owned()
    };

    let primary_metric = if cost_mode {
        if s.totals.estimated_cost_usd > 0.0 {
            format!("~{}", format_usd(s.totals.estimated_cost_usd))
        } else {
            "$0.00".to_owned()
        }
    } else {
        format!("{} tokens", format_tokens(s.totals.total_tokens()))
    };

    let mut right_top: Vec<Element<Msg>> = vec![
        text(primary_metric)
            .mono()
            .size(12.0)
            .weight(650.0)
            .role(if cost_mode && s.totals.estimated_cost_usd == 0.0 { Role::Success } else { Role::Text })
            .into(),
    ];
    if can_open {
        right_top.push(icon(Icon::ChevronRight).size(13.0).role(Role::Text3).into());
    }

    let hit = (s.totals.cache_hit_ratio() * 100.0).round() as u64;
    let mut sub_parts: Vec<String> = vec![
        model_badge,
        plural(s.totals.turns, "turn", "turns"),
    ];
    if cost_mode {
        sub_parts.push(format!("{} tokens", format_tokens(s.totals.total_tokens())));
        if s.totals.cache_savings_usd >= 0.005 {
            sub_parts.push(format!("saved ~{}", format_usd(s.totals.cache_savings_usd)));
        }
    } else {
        sub_parts.push(format!("In {} ({hit}% cached)", format_tokens(s.totals.prompt_tokens)));
        sub_parts.push(format!("Out {}", format_tokens(s.totals.completion_tokens)));
        if s.totals.max_prompt_tokens > 0 {
            sub_parts.push(format!("Peak {} ctx", format_tokens(s.totals.max_prompt_tokens)));
        }
    }
    if s.last_at_secs > 0 && now >= s.last_at_secs {
        sub_parts.push(format_age(s.last_at_secs, now));
    }

    let share = (s.totals.total_tokens() as f32 / max_tok.max(1) as f32).clamp(0.0, 1.0);
    let inner = container(
        column![
            row![
                row_of(left_top).spacing(6.0).align(Align::Center).width(Fill),
                row_of(right_top).spacing(5.0).align(Align::Center),
            ]
            .spacing(10.0)
            .align(Align::Center)
            .width(Fill),
            text(sub_parts.join(" · ")).mono().size(10.5).role(Role::Text3).wrap(),
            limit_bar(share, role),
        ]
        .spacing(4.0)
        .width(Fill),
    )
    .padding([4.0, 6.0])
    .width(Fill);

    if can_open {
        mouse_area(inner)
            .cursor(Cursor::Pointer)
            .on_press(Msg::UsageOpenSession(s.session_id.clone()))
            .tooltip("Open conversation")
            .id(format!("usage-session-row-{idx}"))
            .width(Fill)
            .into()
    } else {
        inner.into()
    }
}

// ---------------------------------------------------------------------------
// Formatting helpers
// ---------------------------------------------------------------------------

fn plural(n: u64, singular: &str, plural: &str) -> String {
    if n == 1 { format!("1 {singular}") } else { format!("{n} {plural}") }
}

fn format_share(part: u64, whole: u64) -> String {
    if whole == 0 || part == 0 {
        return "0%".to_owned();
    }
    format_share_f64(part as f64, whole as f64)
}

fn format_share_f64(part: f64, whole: f64) -> String {
    if whole <= 0.0 || part <= 0.0 {
        return "0%".to_owned();
    }
    let pct = (part / whole) * 100.0;
    if pct < 1.0 {
        "<1%".to_owned()
    } else if pct >= 99.0 && pct < 99.95 {
        format!("{pct:.1}%")
    } else {
        format!("{}%", pct.round() as u64)
    }
}

fn format_duration_secs(secs: f64) -> String {
    let total = secs.round().max(0.0) as u64;
    if total < 60 {
        return format!("{total}s");
    }
    let mins = total / 60;
    let rem_s = total % 60;
    if mins < 60 {
        return if rem_s == 0 { format!("{mins}m") } else { format!("{mins}m {rem_s}s") };
    }
    let hours = mins / 60;
    let rem_m = mins % 60;
    if rem_m == 0 { format!("{hours}h") } else { format!("{hours}h {rem_m}m") }
}

fn format_rate_num(v: f64) -> String {
    if (v - v.round()).abs() < 1e-6 {
        format!("${:.0}", v)
    } else if ((v * 10.0) - (v * 10.0).round()).abs() < 1e-6 {
        format!("${:.2}", v)
    } else {
        format!("${:.2}", v)
    }
}

fn format_rate_pair(r: ModelRates) -> String {
    format!("{}/{} per 1M", format_rate_num(r.input_per_m), format_rate_num(r.output_per_m))
}

fn format_usd(usd: f64) -> String {
    if usd < 0.01 && usd > 0.0 {
        format!("${usd:.4}")
    } else {
        format!("${usd:.2}")
    }
}
