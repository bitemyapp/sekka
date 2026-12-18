//! Dedicated `Usage & Limits` dashboard (`Page::Usage`, `❖U`):
//! - **Limits**: per-account provider rate limits & subscription quota windows.
//! - **Tokens**: 24h / 7d / 30d / 90d token totals, stacked activity chart, and model breakdown.
//! - **Est. Cost**: API-equivalent spend & cache-savings breakdown (local models $0).

use aizome_kit::prelude::*;
use aizome_kit::sidestep_ui::kurbo::Rect;
use aizome_kit::widgets::layout::{column as column_of, row as row_of};
use aizome_kit::{column, row};
use tasuke_models::{
    CloudProvider, LimitAuthKind, LimitStatus, ModelUsageRow, RateLimitSnapshot, UsageBucket, UsageRange, UsageReport,
};

use super::brand_icons::{Brand, brand_icon};
use super::context::{format_age, format_countdown, format_tokens, limit_bar, limit_role, usage_settings_url};
use super::models::tag;
use super::{WIDE, note, panel};
use crate::app::{Account, Msg, Page, Tasuke, UsageTab};

const TABS: [&str; 3] = ["Limits", "Tokens", "Est. Cost"];
const RANGES: [&str; 4] = ["24h", "7d", "30d", "90d"];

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
        container(column_of(sections).spacing(18.0).max_width(WIDE))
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

    // 1. Render all stored snapshots first (sorted by provider, then newest first).
    let mut snaps = store.snapshots.clone();
    snaps.sort_by(|a, b| a.provider.cmp(&b.provider).then_with(|| b.observed_at.cmp(&a.observed_at)));
    for snap in &snaps {
        if snap.windows.is_empty() {
            continue;
        }
        rendered_keys.push((snap.provider, snap.auth_kind, snap.account_key.clone()));
        cards.push(limit_snapshot_card(snap, now_secs));
    }

    // 2. Render connected local cloud accounts that have not yet reported a snapshot.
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

    // 3. Local hardware summary card.
    if cards.is_empty() {
        let heading = match &app.usage_panel.machine {
            Some(host) => format!("No cloud rate limits recorded on {host}"),
            None => "Local models have no rate limits".to_owned(),
        };
        let sub = match &app.usage_panel.machine {
            Some(_) => "Cloud rate limits appear here once turns run on this machine or after clicking Refresh to probe installed Antigravity / Codex CLIs.",
            None => "Connect Anthropic, OpenAI, or Google in Models — or click Refresh to probe installed Antigravity / Codex CLIs.",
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
        body = body.push(win_col);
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

fn connected_placeholder_card(provider: CloudProvider, acct: &Account, loading: bool) -> Element<Msg> {
    let (auth_label, detail, url, can_probe) = match (provider, acct) {
        (CloudProvider::Anthropic, Account::ClaudeCli { label, .. }) => (
            label.as_str(),
            "Claude subscription limits populate automatically on your next Claude turn from Claude Code's rate_limit_event stream.",
            Some(tasuke_models::claude_cli::CLAUDE_USAGE_SETTINGS_URL),
            false,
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

fn tokens_view(app: &Tasuke) -> Vec<Element<Msg>> {
    let up = &app.usage_panel;
    let Some(report) = &up.report else {
        return vec![loading_or_empty(up.loading, up.range)];
    };
    if report.totals.turns == 0 {
        return vec![loading_or_empty(false, up.range)];
    }

    let t = &report.totals;
    let hit = (t.cache_hit_ratio() * 100.0).round() as u64;
    let kpis = row![
        kpi_card("Total tokens", format_tokens(t.total_tokens()), format!("{} turns · {} req", t.turns, t.requests), Role::Text),
        kpi_card("Input", format_tokens(t.prompt_tokens), format!("{} fresh", format_tokens(t.fresh_prompt_tokens())), Role::Accent),
        kpi_card("Cached", format_tokens(t.cached_tokens), format!("{hit}% cache hit"), Role::Cyan),
        kpi_card("Output", format_tokens(t.completion_tokens), format!("{} tool calls", t.tool_calls), Role::Violet),
    ]
    .spacing(10.0)
    .width(Fill);

    let chart_card = panel(
        column![
            row![
                text(format!("Token activity · {}", report.range.label()))
                    .mono()
                    .size(10.5)
                    .letter_spacing(0.8)
                    .caps()
                    .role(Role::Text3),
                spacer(),
                chart_legend(&[(Role::Cyan, "Cached"), (Role::Accent, "Fresh"), (Role::Violet, "Output")]),
            ]
            .align(Align::Center)
            .width(Fill),
            token_chart(&report.buckets),
            bucket_axis_labels(&report.buckets),
        ]
        .spacing(8.0)
        .width(Fill),
    );

    let table_card = model_tokens_table(report);
    vec![kpis.into(), chart_card, table_card]
}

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

    let t = &report.totals;
    let kpis = row![
        kpi_card("Est. API-equiv", format_usd(t.estimated_cost_usd), format!("last {}", report.range.label()), Role::Text),
        kpi_card("Cache savings", format_usd(t.cache_savings_usd), format!("{} cached", format_tokens(t.cached_tokens)), Role::Success),
        kpi_card("Cloud turns", report.cloud_turns.to_string(), "metered at list rate".into(), Role::Accent),
        kpi_card("Local turns", report.local_turns.to_string(), "$0 on your GPU".into(), Role::Success),
    ]
    .spacing(10.0)
    .width(Fill);

    let chart_card = panel(
        column![
            row![
                text(format!("Estimated daily / hourly spend · {}", report.range.label()))
                    .mono()
                    .size(10.5)
                    .letter_spacing(0.8)
                    .caps()
                    .role(Role::Text3),
                spacer(),
                text(format!("Peak {}", format_usd(report.buckets.iter().map(|b| b.estimated_cost_usd).fold(0.0, f64::max))))
                    .mono()
                    .size(11.0)
                    .role(Role::Text3),
            ]
            .align(Align::Center)
            .width(Fill),
            cost_chart(&report.buckets),
            bucket_axis_labels(&report.buckets),
        ]
        .spacing(8.0)
        .width(Fill),
    );

    let table_card = model_cost_table(report);
    vec![disclaimer, kpis.into(), chart_card, table_card]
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

fn kpi_card(title: &str, value: String, sub: String, value_role: Role) -> Element<Msg> {
    container(
        column![
            text(title.to_owned()).mono().size(10.0).letter_spacing(0.8).caps().role(Role::Text3),
            text(value).mono().size(18.0).weight(700.0).role(value_role),
            text(sub).size(11.0).role(Role::Text3),
        ]
        .spacing(3.0)
        .width(Fill),
    )
    .padding([11.0, 12.0])
    .fill(Tone::Chrome)
    .border(Edge::Line)
    .bevel()
    .width(Fill)
    .into()
}

fn chart_legend(items: &[(Role, &str)]) -> Element<Msg> {
    let chips: Vec<Element<Msg>> = items
        .iter()
        .map(|&(role, label)| {
            let key: u8 = match role {
                Role::Cyan => 1,
                Role::Accent => 2,
                Role::Violet => 3,
                _ => 0,
            };
            let sw = canvas(key, |c, r, &k, theme| {
                let role = match k {
                    1 => Role::Cyan,
                    2 => Role::Accent,
                    3 => Role::Violet,
                    _ => Role::Text3,
                };
                c.fill_rect(r, theme.role(role));
            })
            .width(8.0)
            .height(8.0);
            row![sw, text(label.to_owned()).size(11.0).role(Role::Text3)].spacing(4.0).align(Align::Center).into()
        })
        .collect();
    row_of(chips).spacing(10.0).align(Align::Center).into()
}

#[derive(Hash)]
struct TokenChartShape {
    /// Per-bucket `(cached_permille, fresh_permille, output_permille)` scaled to peak height (`0..=1000`).
    bars: Vec<(u16, u16, u16)>,
}

fn token_chart(buckets: &[UsageBucket]) -> Element<Msg> {
    let max_tok = buckets.iter().map(UsageBucket::total_tokens).max().unwrap_or(0).max(1) as f64;
    let bars = buckets
        .iter()
        .map(|b| {
            let cached = b.cached_tokens.min(b.prompt_tokens);
            let fresh = b.prompt_tokens.saturating_sub(cached);
            let out = b.completion_tokens;
            let scale = |v: u64| ((v as f64 / max_tok).clamp(0.0, 1.0) * 1000.0).round() as u16;
            (scale(cached), scale(fresh), scale(out))
        })
        .collect();
    canvas(TokenChartShape { bars }, |c, r, s, theme| {
        c.fill_rect(r, theme.sunk());
        // Midline guide
        let mid_y = (r.y0 + r.height() * 0.5).round();
        c.fill_rect(Rect::new(r.x0, mid_y, r.x1, mid_y + 1.0), theme.line());
        let n = s.bars.len().max(1) as f64;
        let inner_w = (r.width() - 12.0).max(1.0);
        let slot = inner_w / n;
        let gap = if slot >= 12.0 { (slot * 0.22).clamp(4.0, 14.0) } else if slot >= 6.0 { 2.0 } else { 1.0 };
        let bar_w = (slot - gap).max(1.5);
        let h_avail = (r.height() - 10.0).max(1.0);
        for (i, &(cached, fresh, out)) in s.bars.iter().enumerate() {
            let x0 = (r.x0 + 6.0 + i as f64 * slot + gap * 0.5).round();
            let x1 = (x0 + bar_w).round().min(r.x1 - 4.0);
            let mut y_bot = (r.y1 - 4.0).round();
            for (pm, role) in [(cached, Role::Cyan), (fresh, Role::Accent), (out, Role::Violet)] {
                if pm == 0 {
                    continue;
                }
                let seg_h = (h_avail * f64::from(pm) / 1000.0).max(1.5);
                let y_top = (y_bot - seg_h).round().max(r.y0 + 4.0);
                if y_top < y_bot {
                    c.fill_rect(Rect::new(x0, y_top, x1, y_bot), theme.role(role));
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
    .height(104.0)
    .width(Fill)
    .into()
}

#[derive(Hash)]
struct CostChartShape {
    bars: Vec<u16>,
}

fn cost_chart(buckets: &[UsageBucket]) -> Element<Msg> {
    let max_usd = buckets.iter().map(|b| b.estimated_cost_usd).fold(0.0, f64::max).max(1e-9);
    let bars = buckets
        .iter()
        .map(|b| ((b.estimated_cost_usd / max_usd).clamp(0.0, 1.0) * 1000.0).round() as u16)
        .collect();
    canvas(CostChartShape { bars }, |c, r, s, theme| {
        c.fill_rect(r, theme.sunk());
        let mid_y = (r.y0 + r.height() * 0.5).round();
        c.fill_rect(Rect::new(r.x0, mid_y, r.x1, mid_y + 1.0), theme.line());
        let n = s.bars.len().max(1) as f64;
        let inner_w = (r.width() - 12.0).max(1.0);
        let slot = inner_w / n;
        let gap = if slot >= 12.0 { (slot * 0.22).clamp(4.0, 14.0) } else if slot >= 6.0 { 2.0 } else { 1.0 };
        let bar_w = (slot - gap).max(1.5);
        let h_avail = (r.height() - 10.0).max(1.0);
        for (i, &pm) in s.bars.iter().enumerate() {
            if pm == 0 {
                continue;
            }
            let x0 = (r.x0 + 6.0 + i as f64 * slot + gap * 0.5).round();
            let x1 = (x0 + bar_w).round().min(r.x1 - 4.0);
            let y_bot = (r.y1 - 4.0).round();
            let seg_h = (h_avail * f64::from(pm) / 1000.0).max(2.0);
            let y_top = (y_bot - seg_h).round().max(r.y0 + 4.0);
            c.fill_rect(Rect::new(x0, y_top, x1, y_bot), theme.role(Role::Accent));
        }
        let line = theme.line2();
        c.fill_rect(Rect::new(r.x0, r.y0, r.x1, r.y0 + 1.0), line);
        c.fill_rect(Rect::new(r.x0, r.y1 - 1.0, r.x1, r.y1), line);
        c.fill_rect(Rect::new(r.x0, r.y0, r.x0 + 1.0, r.y1), line);
        c.fill_rect(Rect::new(r.x1 - 1.0, r.y0, r.x1, r.y1), line);
    })
    .height(96.0)
    .width(Fill)
    .into()
}

fn bucket_axis_labels(buckets: &[UsageBucket]) -> Element<Msg> {
    if buckets.is_empty() {
        return space(0.0);
    }
    let first = buckets.first().map(|b| b.label.clone()).unwrap_or_default();
    let mid = buckets.get(buckets.len() / 2).map(|b| b.label.clone()).unwrap_or_default();
    let last = buckets.last().map(|b| b.label.clone()).unwrap_or_default();
    row![
        text(first).mono().size(10.5).role(Role::Text3),
        spacer(),
        text(mid).mono().size(10.5).role(Role::Text3),
        spacer(),
        text(last).mono().size(10.5).role(Role::Text3),
    ]
    .width(Fill)
    .into()
}

fn model_tokens_table(report: &UsageReport) -> Element<Msg> {
    let total_max = report.by_model.iter().map(|m| m.totals.total_tokens()).max().unwrap_or(1).max(1);
    let mut rows: Vec<Element<Msg>> = vec![
        text("By model").mono().size(10.5).letter_spacing(0.8).caps().role(Role::Text3).into(),
    ];
    for m in &report.by_model {
        rows.push(model_token_row(m, total_max));
    }
    panel(column_of(rows).spacing(10.0).width(Fill))
}

fn model_token_row(m: &ModelUsageRow, max_tokens: u64) -> Element<Msg> {
    let hit = (m.totals.cache_hit_ratio() * 100.0).round() as u64;
    let share = (m.totals.total_tokens() as f32 / max_tokens.max(1) as f32).clamp(0.0, 1.0);
    let mut left: Vec<Element<Msg>> = vec![
        brand_icon(Brand::from_provider(m.provider), 14.0, false),
        text(m.model.clone()).size(12.5).weight(600.0).into(),
    ];
    if m.is_local() {
        left.push(tag("Local", Role::Success));
    }
    let stats = format!(
        "{} turns · {} in ({hit}% cached) · {} out",
        m.totals.turns,
        format_tokens(m.totals.prompt_tokens),
        format_tokens(m.totals.completion_tokens),
    );
    column![
        row![
            row_of(left).spacing(6.0).align(Align::Center),
            spacer(),
            text(stats).mono().size(11.5).role(Role::Text2),
        ]
        .align(Align::Center)
        .width(Fill),
        limit_bar(share, if m.is_local() { Role::Success } else { Role::Accent }),
    ]
    .spacing(4.0)
    .width(Fill)
    .into()
}

fn model_cost_table(report: &UsageReport) -> Element<Msg> {
    let mut rows: Vec<Element<Msg>> = vec![
        text("Estimated API-equivalent cost by model")
            .mono()
            .size(10.5)
            .letter_spacing(0.8)
            .caps()
            .role(Role::Text3)
            .into(),
    ];
    let mut sorted = report.by_model.clone();
    sorted.sort_by(|a, b| {
        b.totals
            .estimated_cost_usd
            .total_cmp(&a.totals.estimated_cost_usd)
            .then_with(|| b.totals.total_tokens().cmp(&a.totals.total_tokens()))
    });
    for m in &sorted {
        let mut left: Vec<Element<Msg>> = vec![
            brand_icon(Brand::from_provider(m.provider), 14.0, false),
            text(m.model.clone()).size(12.5).weight(600.0).into(),
        ];
        if m.is_local() {
            left.push(tag("Local", Role::Success));
        }
        let cost_label = if m.is_local() {
            "$0.00".to_owned()
        } else if m.pricing_known {
            format!("~{}", format_usd(m.totals.estimated_cost_usd))
        } else {
            "—".to_owned()
        };
        let saved_note = if m.totals.cache_savings_usd >= 0.005 {
            format!("saved ~{} · ", format_usd(m.totals.cache_savings_usd))
        } else {
            String::new()
        };
        rows.push(
            row![
                row_of(left).spacing(6.0).align(Align::Center),
                spacer(),
                text(format!("{saved_note}{} tokens", format_tokens(m.totals.total_tokens())))
                    .mono()
                    .size(11.5)
                    .role(Role::Text3),
                text(cost_label)
                    .mono()
                    .size(12.5)
                    .weight(600.0)
                    .role(if m.is_local() { Role::Success } else { Role::Text }),
            ]
            .spacing(10.0)
            .align(Align::Center)
            .width(Fill)
            .into(),
        );
    }
    panel(column_of(rows).spacing(10.0).width(Fill))
}

fn format_usd(usd: f64) -> String {
    if usd < 0.01 && usd > 0.0 {
        format!("${usd:.4}")
    } else {
        format!("${usd:.2}")
    }
}
