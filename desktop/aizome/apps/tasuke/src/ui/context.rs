//! Live context-window gauge and token usage breakdown popover in the composer.

use std::f64::consts::{FRAC_PI_2, TAU};

use aizome_kit::prelude::*;
use aizome_kit::sidestep_ui::kurbo::{Arc as KurboArc, Circle, Point, Rect, Vec2};
use aizome_kit::sidestep_ui::{Cursor, LineCap, StrokeStyle};
use aizome_kit::widgets::layout::row as row_of;
use aizome_kit::{column, row};

use crate::app::{ComposerPanel, Conversation, ModelChoice, Msg, Page, Tasuke};
use tasuke_models::{CloudProvider, LimitAuthKind, LimitStatus, RateLimitSnapshot, RateLimitWindow};

/// Format token counts compactly for gauges and breakdown rows (`842`, `4.8k`, `128k`, `1.0M`).
pub(crate) fn format_tokens(n: u64) -> String {
    if n < 1_000 {
        return n.to_string();
    }
    if n < 99_950 {
        let tenths = (n + 50) / 100;
        let whole = tenths / 10;
        let frac = tenths % 10;
        return if frac == 0 { format!("{whole}k") } else { format!("{whole}.{frac}k") };
    }
    if n < 999_500 {
        return format!("{}k", (n + 500) / 1_000);
    }
    let tenths = (n + 50_000) / 100_000;
    let whole = tenths / 10;
    let frac = tenths % 10;
    if frac == 0 { format!("{whole}M") } else { format!("{whole}.{frac}M") }
}

/// Format an integer with thousands separators (`42,180`).
fn format_exact(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        let rem = s.len() - i;
        if i > 0 && rem.is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn format_pct(used: u64, window: u64) -> String {
    if window == 0 || used == 0 {
        return "0%".to_owned();
    }
    let pct = (used as f64 / window as f64) * 100.0;
    if pct < 1.0 {
        "<1%".to_owned()
    } else {
        format!("{}%", pct.round() as u64)
    }
}

fn meter_role(fraction: f64) -> Role {
    if fraction >= 0.90 {
        Role::Danger
    } else if fraction >= 0.70 {
        Role::Warning
    } else {
        Role::Accent
    }
}

pub(super) fn limit_role(w: &RateLimitWindow, now_secs: u64) -> Role {
    match w.effective_status(now_secs) {
        LimitStatus::Rejected => Role::Danger,
        LimitStatus::Warning => Role::Warning,
        LimitStatus::Allowed => {
            if w.is_using_overage {
                Role::Warning
            } else {
                meter_role(f64::from(w.effective_utilization(now_secs)))
            }
        }
    }
}

pub(super) fn format_countdown(resets_at: u64, now_secs: u64) -> String {
    if resets_at <= now_secs {
        return "reset".to_owned();
    }
    let rem = resets_at - now_secs;
    if rem < 60 {
        return format!("resets in {rem}s");
    }
    let mins = rem / 60;
    if mins < 60 {
        return format!("resets in {mins}m");
    }
    let hours = mins / 60;
    let rem_mins = mins % 60;
    if hours < 24 {
        return if rem_mins == 0 { format!("resets in {hours}h") } else { format!("resets in {hours}h {rem_mins}m") };
    }
    let days = hours / 24;
    let rem_hours = hours % 24;
    if rem_hours == 0 { format!("resets in {days}d") } else { format!("resets in {days}d {rem_hours}h") }
}

pub(super) fn format_age(observed_at: u64, now_secs: u64) -> String {
    if now_secs <= observed_at {
        return "just now".to_owned();
    }
    let age = now_secs - observed_at;
    if age < 60 {
        return "just now".to_owned();
    }
    let mins = age / 60;
    if mins < 60 {
        return format!("{mins}m ago");
    }
    let hours = mins / 60;
    if hours < 24 {
        return format!("{hours}h ago");
    }
    format!("{}d ago", hours / 24)
}

fn active_limit_snapshot<'a>(app: &'a Tasuke, c: &'a Conversation) -> Option<&'a RateLimitSnapshot> {
    let provider = active_choice(app, c).and_then(|m| m.provider())?;
    app.models.rate_limit_for(provider).filter(|s| !s.windows.is_empty())
}

pub(super) fn usage_settings_url(snap: &RateLimitSnapshot) -> Option<&'static str> {
    match (snap.provider, snap.auth_kind) {
        (CloudProvider::Anthropic, LimitAuthKind::ClaudeCli) => Some(tasuke_models::claude_cli::CLAUDE_USAGE_SETTINGS_URL),
        (CloudProvider::OpenAi, LimitAuthKind::Subscription) => Some(tasuke_models::chatgpt::CHATGPT_USAGE_SETTINGS_URL),
        _ => None,
    }
}

#[derive(Hash)]
struct LimitBarShape {
    share: u32,
    warn: u8,
}

pub(super) fn limit_bar(util: f32, role: Role) -> Element<Msg> {
    let share = (f64::from(util.clamp(0.0, 1.0)) * 10_000.0).round() as u32;
    let warn = match role {
        Role::Danger => 2,
        Role::Warning => 1,
        Role::Success => 3,
        _ => 0,
    };
    canvas(LimitBarShape { share, warn }, |c, r, s, theme| {
        c.fill_rect(r, theme.sunk());
        if s.share > 0 {
            let fill_role = match s.warn {
                3 => Role::Success,
                2 => Role::Danger,
                1 => Role::Warning,
                _ => Role::Accent,
            };
            let w = (r.width() * f64::from(s.share) / 10_000.0).max(2.0);
            let x1 = (r.x0 + w).round().min(r.x1);
            c.fill_rect(Rect::new(r.x0.round(), r.y0, x1, r.y1), theme.role(fill_role));
        }
        let line = theme.line2();
        c.fill_rect(Rect::new(r.x0, r.y0, r.x1, r.y0 + 1.0), line);
        c.fill_rect(Rect::new(r.x0, r.y1 - 1.0, r.x1, r.y1), line);
        c.fill_rect(Rect::new(r.x0, r.y0, r.x0 + 1.0, r.y1), line);
        c.fill_rect(Rect::new(r.x1 - 1.0, r.y0, r.x1, r.y1), line);
    })
    .height(6.0)
    .width(Fill)
    .into()
}

fn active_choice<'a>(app: &'a Tasuke, c: &'a Conversation) -> Option<ModelChoice> {
    c.transcript.model.clone().or_else(|| app.models.current_choice())
}

/// Resolve the active context window size (in tokens) and its provenance label.
fn resolve_window(app: &Tasuke, c: &Conversation) -> (Option<u64>, &'static str) {
    if let Some(w) = c.transcript.usage.context_window.filter(|&w| w > 0) {
        return (Some(w), "reported by model server");
    }
    let choice = active_choice(app, c);
    if let Some(w) = app.models.context_window_for(choice.as_ref()).filter(|&w| w > 0) {
        return (Some(w), "model window");
    }
    (None, "context window unknown")
}

#[derive(Hash)]
struct RingShape {
    /// Fill fraction in ten-thousandths (`0..=10_000`), or `u32::MAX` when unknown.
    fill: u32,
    live: bool,
    warn: u8,
}

fn ring(fraction: Option<f64>, live: bool, override_warn: u8) -> Element<Msg> {
    let (fill, warn) = match fraction {
        Some(f) => {
            let clamped = f.clamp(0.0, 1.0);
            let warn = if clamped >= 0.90 {
                2
            } else if clamped >= 0.70 {
                1
            } else {
                0
            };
            ((clamped * 10_000.0).round() as u32, warn.max(override_warn))
        }
        None => (u32::MAX, override_warn),
    };
    canvas(RingShape { fill, live, warn }, |c, r, s, theme| {
        let center = Point::new((r.x0 + r.x1) * 0.5, (r.y0 + r.y1) * 0.5);
        let radius = (r.width().min(r.height()) * 0.5 - 1.5).max(2.0);
        let track = Circle::new(center, radius);
        c.stroke(&track, &StrokeStyle::new(1.75), theme.line2());
        let role = match s.warn {
            2 => Role::Danger,
            1 => Role::Warning,
            _ => Role::Accent,
        };
        let color = theme.role(role);
        if s.fill != u32::MAX && s.fill > 0 {
            let frac = (f64::from(s.fill) / 10_000.0).clamp(0.04, 1.0);
            if frac >= 0.999 {
                c.stroke(&track, &StrokeStyle::new(2.0), color);
            } else {
                let arc = KurboArc::new(center, Vec2::new(radius, radius), -FRAC_PI_2, frac * TAU, 0.0);
                c.stroke(&arc, &StrokeStyle::new(2.0).with_cap(LineCap::Round), color);
            }
        }
        if s.live {
            c.fill(&Circle::new(center, 1.8), color);
        }
    })
    .width(14.0)
    .height(14.0)
    .into()
}

#[derive(Hash)]
struct ContextBarShape {
    cached_share: u32,
    fresh_share: u32,
    warn: u8,
}

fn context_bar(used: u64, cached: u64, window: u64) -> Element<Msg> {
    let w = window.max(1) as f64;
    let total_frac = (used as f64 / w).clamp(0.0, 1.0);
    let cached_capped = cached.min(used);
    let fresh = used.saturating_sub(cached_capped);
    let cached_share = ((cached_capped as f64 / w).clamp(0.0, 1.0) * 10_000.0).round() as u32;
    let fresh_share = ((fresh as f64 / w).clamp(0.0, 1.0) * 10_000.0).round() as u32;
    let warn = if total_frac >= 0.90 {
        2
    } else if total_frac >= 0.70 {
        1
    } else {
        0
    };
    canvas(ContextBarShape { cached_share, fresh_share, warn }, |c, r, s, theme| {
        c.fill_rect(r, theme.sunk());
        let mut x = r.x0;
        if s.cached_share > 0 {
            let w = (r.width() * f64::from(s.cached_share) / 10_000.0).max(1.0);
            let x1 = (x + w).round().min(r.x1);
            c.fill_rect(Rect::new(x.round(), r.y0, x1, r.y1), theme.role(Role::Cyan));
            x = x1;
        }
        if s.fresh_share > 0 && x < r.x1 {
            let fresh_role = match s.warn {
                2 => Role::Danger,
                1 => Role::Warning,
                _ => Role::Accent,
            };
            let w = (r.width() * f64::from(s.fresh_share) / 10_000.0).max(1.0);
            let x1 = (x + w).round().min(r.x1);
            if x > r.x0 + 0.5 {
                c.fill_rect(Rect::new(x.round(), r.y0, x.round() + 1.0, r.y1), theme.sunk());
            }
            c.fill_rect(Rect::new(x.round(), r.y0, x1, r.y1), theme.role(fresh_role));
        }
        let line = theme.line2();
        c.fill_rect(Rect::new(r.x0, r.y0, r.x1, r.y0 + 1.0), line);
        c.fill_rect(Rect::new(r.x0, r.y1 - 1.0, r.x1, r.y1), line);
        c.fill_rect(Rect::new(r.x0, r.y0, r.x0 + 1.0, r.y1), line);
        c.fill_rect(Rect::new(r.x1 - 1.0, r.y0, r.x1, r.y1), line);
    })
    .height(8.0)
    .width(Fill)
    .into()
}

fn swatch(role: Option<Role>) -> Element<Msg> {
    let key: u8 = match role {
        Some(Role::Cyan) => 1,
        Some(Role::Accent) => 2,
        Some(Role::Warning) => 3,
        Some(Role::Danger) => 4,
        _ => 0,
    };
    canvas(key, |c, r, &k, theme| match k {
        1 => c.fill_rect(r, theme.role(Role::Cyan)),
        2 => c.fill_rect(r, theme.role(Role::Accent)),
        3 => c.fill_rect(r, theme.role(Role::Warning)),
        4 => c.fill_rect(r, theme.role(Role::Danger)),
        _ => {
            c.fill_rect(r, theme.sunk());
            let l = theme.line2();
            c.fill_rect(Rect::new(r.x0, r.y0, r.x1, r.y0 + 1.0), l);
            c.fill_rect(Rect::new(r.x0, r.y1 - 1.0, r.x1, r.y1), l);
            c.fill_rect(Rect::new(r.x0, r.y0, r.x0 + 1.0, r.y1), l);
            c.fill_rect(Rect::new(r.x1 - 1.0, r.y0, r.x1, r.y1), l);
        }
    })
    .width(8.0)
    .height(8.0)
    .into()
}

/// Compact context & live-token trigger placed in the composer toolbar.
/// Returns `None` on fresh conversations with no reported usage or tight provider limits.
pub(super) fn trigger(app: &Tasuke, c: &Conversation) -> Option<Element<Msg>> {
    let u = &c.transcript.usage;
    let now_secs = (app.now() / 1000).max(0) as u64;
    let limit_snap = active_limit_snapshot(app, c);
    let tight_limit = limit_snap.and_then(|s| s.tightest_window(now_secs)).filter(|w| w.is_tight(now_secs));
    if !u.has_data() && tight_limit.is_none() {
        return None;
    }
    let ctx_tokens = u.current_context_tokens();
    let (window, _) = resolve_window(app, c);
    let fraction = if u.has_data() {
        window.filter(|&w| w > 0).map(|w| ctx_tokens as f64 / w as f64)
    } else {
        tight_limit.map(|w| f64::from(w.effective_utilization(now_secs)))
    };
    let live = (c.is_busy() || c.transcript.busy) && u.is_live();

    let limit_warn = match tight_limit {
        Some(w) if w.effective_status(now_secs) == LimitStatus::Rejected || w.effective_utilization(now_secs) >= 0.95 => 2,
        Some(_) => 1,
        None => 0,
    };

    let label = if u.has_data() {
        match (window, ctx_tokens) {
            (Some(w), used) if used > 0 => {
                let pct = format_pct(used, w);
                if live
                    && let Some(turn) = u.live_turn
                    && turn.completion_tokens > 0
                {
                    format!("{pct} · {}", format_tokens(turn.completion_tokens))
                } else {
                    pct
                }
            }
            _ => format_tokens(u.total_tokens()),
        }
    } else if let Some(w) = tight_limit {
        if w.effective_status(now_secs) == LimitStatus::Rejected {
            "Limit".into()
        } else {
            format!("{}%", (w.effective_utilization(now_secs) * 100.0).round() as u64)
        }
    } else {
        String::new()
    };

    let text_role = if limit_warn == 2 || fraction.is_some_and(|f| f >= 0.90) {
        Role::Danger
    } else if limit_warn == 1 || fraction.is_some_and(|f| f >= 0.70) {
        Role::Warning
    } else if live {
        Role::Accent
    } else {
        Role::Text2
    };

    let mut tip_lines = Vec::new();
    if u.has_data() {
        match (window, ctx_tokens) {
            (Some(w), used) if used > 0 => {
                tip_lines.push(format!("Context: {} / {} ({})", format_tokens(used), format_tokens(w), format_pct(used, w)));
            }
            (_, used) if used > 0 => {
                tip_lines.push(format!("Context: {} tokens", format_tokens(used)));
            }
            _ => {}
        }
        if let Some(turn) = u.active_turn() {
            let heading = if live { "This turn (live)" } else { "Last turn" };
            let cache_note = if turn.prompt_tokens > 0 && turn.cached_tokens > 0 {
                let hit = ((turn.cached_tokens as f64 / turn.prompt_tokens as f64) * 100.0).round() as u64;
                format!(" ({hit}% cached)")
            } else {
                String::new()
            };
            tip_lines.push(format!(
                "{heading}: {} in{cache_note} · {} out",
                format_tokens(turn.prompt_tokens),
                format_tokens(turn.completion_tokens),
            ));
        }
        if u.total_turns() > 1 {
            tip_lines.push(format!("Total: {} tokens across {} turns", format_tokens(u.total_tokens()), u.total_turns()));
        }
    }
    if let Some(snap) = limit_snap
        && let Some(w) = snap.tightest_window(now_secs)
    {
        let pct = (w.effective_utilization(now_secs) * 100.0).round() as u64;
        let reset = w.resets_at.map(|r| format!(" · {}", format_countdown(r, now_secs))).unwrap_or_default();
        tip_lines.push(format!("{} {}: {pct}%{reset}", snap.provider.company(), w.label));
    }
    tip_lines.push("Click for token & limit breakdown".into());

    let open = matches!(app.composer_panel, Some(ComposerPanel::Context(id)) if id == c.id);
    let inner = row![
        ring(fraction, live, limit_warn),
        text(label).mono().size(11.5).weight(if open || live || limit_warn > 0 { 600.0 } else { 500.0 }).role(text_role),
    ]
    .spacing(5.0)
    .align(Align::Center);
    let pill = if open {
        container(inner).padding([4.0, 8.0]).fill(Tone::Sunk).border(Edge::Line2)
    } else {
        container(inner).padding([4.0, 8.0]).border(Edge::Line)
    };
    Some(
        mouse_area(pill)
            .on_press(Msg::ContextOpen(c.id))
            .cursor(Cursor::Pointer)
            .tooltip(tip_lines.join("\n"))
            .id("composer-context")
            .into(),
    )
}

fn metric_row(label: &str, value: String, value_role: Role) -> Element<Msg> {
    row![
        text(label.to_owned()).size(12.0).role(Role::Text2),
        spacer(),
        text(value).mono().size(12.0).role(value_role),
    ]
    .align(Align::Center)
    .width(Fill)
    .into()
}

/// Popover panel showing the context window gauge and turn / conversation token breakdown.
pub(super) fn panel(app: &Tasuke, c: &Conversation) -> Element<Msg> {
    let u = &c.transcript.usage;
    let ctx_tokens = u.current_context_tokens();
    let (window, window_source) = resolve_window(app, c);
    let live = (c.is_busy() || c.transcript.busy) && u.is_live();

    let mut header_items: Vec<Element<Msg>> = vec![text("Context & Tokens").size(14.0).weight(600.0).into()];
    if live {
        header_items.push(super::models::tag("Live", Role::Accent));
    }
    header_items.push(spacer().into());
    header_items.push(super::close_panel());
    let mut body = column![row_of(header_items).spacing(7.0).width(Fill).align(Align::Center)]
        .spacing(9.0)
        .width(Fill);

    // Context window summary + stacked bar
    let active_turn = u.active_turn();
    let last_cached = active_turn.map_or(0, |t| {
        if t.requests <= 1 {
            t.cached_tokens.min(ctx_tokens)
        } else if t.prompt_tokens > 0 {
            let share = (t.cached_tokens as f64 / t.prompt_tokens as f64).clamp(0.0, 1.0);
            (ctx_tokens as f64 * share).round() as u64
        } else {
            0
        }
    });

    if let Some(w) = window {
        let frac = (ctx_tokens as f64 / w as f64).clamp(0.0, 1.0);
        let role = meter_role(frac);
        body = body
            .push(
                row![
                    text(format!("{} / {}", format_tokens(ctx_tokens), format_tokens(w)))
                        .mono()
                        .size(13.0)
                        .weight(600.0),
                    spacer(),
                    text(format_pct(ctx_tokens, w)).mono().size(12.5).weight(600.0).role(role),
                ]
                .align(Align::Center)
                .width(Fill),
            )
            .push(context_bar(ctx_tokens, last_cached, w));

        let fresh = ctx_tokens.saturating_sub(last_cached);
        let remaining = w.saturating_sub(ctx_tokens);
        let mut legend_items: Vec<Element<Msg>> = Vec::new();
        if last_cached > 0 {
            legend_items.push(
                row![swatch(Some(Role::Cyan)), text(format!("Cached {}", format_tokens(last_cached))).size(11.0).role(Role::Text3)]
                    .spacing(4.0)
                    .align(Align::Center)
                    .into(),
            );
        }
        legend_items.push(
            row![swatch(Some(role)), text(format!("Fresh {}", format_tokens(fresh))).size(11.0).role(Role::Text3)]
                .spacing(4.0)
                .align(Align::Center)
                .into(),
        );
        legend_items.push(
            row![swatch(None), text(format!("Free {}", format_tokens(remaining))).size(11.0).role(Role::Text3)]
                .spacing(4.0)
                .align(Align::Center)
                .into(),
        );
        body = body.push(row_of(legend_items).spacing(10.0).width(Fill));
    } else {
        body = body.push(
            row![
                text("Current context").size(12.0).role(Role::Text2),
                spacer(),
                text(format!("{} tokens", format_exact(ctx_tokens))).mono().size(12.5).weight(600.0),
            ]
            .align(Align::Center)
            .width(Fill),
        );
    }

    let model_line = active_choice(app, c)
        .map(|choice| format!("{} · {window_source}", app.models.choice_name(&choice)))
        .unwrap_or_else(|| window_source.to_owned());
    body = body.push(text(model_line).size(11.5).role(Role::Text3).wrap().width(Fill));

    // Active turn (live or last completed)
    if let Some(turn) = active_turn {
        body = body.push(divider().edge(Edge::Line));
        let heading = if live { "This turn (in progress)" } else { "Last turn" };
        body = body.push(text(heading).mono().size(10.5).letter_spacing(0.8).caps().role(Role::Text3));

        let input_val = if turn.prompt_tokens > 0 && turn.cached_tokens > 0 {
            let hit = ((turn.cached_tokens as f64 / turn.prompt_tokens as f64) * 100.0).round() as u64;
            format!("{} ({hit}% cached)", format_tokens(turn.prompt_tokens))
        } else {
            format_tokens(turn.prompt_tokens)
        };
        body = body.push(metric_row("Input", input_val, Role::Text));
        if turn.cache_write_tokens > 0 {
            body = body.push(metric_row("Cache write", format_tokens(turn.cache_write_tokens), Role::Text2));
        }
        body = body.push(metric_row("Output", format_tokens(turn.completion_tokens), Role::Text));

        let mut meta = Vec::new();
        if turn.requests > 0 {
            meta.push(if turn.requests == 1 { "1 request".into() } else { format!("{} requests", turn.requests) });
        }
        if turn.tool_calls > 0 {
            meta.push(if turn.tool_calls == 1 { "1 tool".into() } else { format!("{} tools", turn.tool_calls) });
        }
        if !live
            && let Some(tps) = c.transcript.decode_tps
            && tps > 0.0
        {
            meta.push(format!("{tps:.0} tok/s"));
        }
        if !meta.is_empty() {
            body = body.push(metric_row("Activity", meta.join(" · "), Role::Text3));
        }
    }

    // Conversation cumulative totals
    let turns = u.total_turns();
    let total_in = u.total_prompt_tokens();
    let total_cached = u.total_cached_tokens();
    let total_out = u.total_completion_tokens();
    let total_all = u.total_tokens();
    let show_totals = turns > 1
        || active_turn.is_none_or(|t| t.prompt_tokens != total_in || t.completion_tokens != total_out);
    if show_totals && total_all > 0 {
        body = body.push(divider().edge(Edge::Line));
        body = body.push(
            row![
                text("Conversation total").mono().size(10.5).letter_spacing(0.8).caps().role(Role::Text3),
                spacer(),
                text(if turns == 1 { "1 turn".into() } else { format!("{turns} turns") })
                    .size(11.0)
                    .role(Role::Text3),
            ]
            .align(Align::Center)
            .width(Fill),
        );
        let in_text = if total_in > 0 && total_cached > 0 {
            let hit = ((total_cached as f64 / total_in as f64) * 100.0).round() as u64;
            format!("{} ({hit}% cached)", format_tokens(total_in))
        } else {
            format_tokens(total_in)
        };
        body = body.push(metric_row("Input", in_text, Role::Text));
        body = body.push(metric_row("Output", format_tokens(total_out), Role::Text));
        body = body.push(metric_row(
            "Total",
            format!("{} ({})", format_tokens(total_all), format_exact(total_all)),
            Role::Text2,
        ));
    }

    // Passively observed provider rate limits / subscription quota windows
    let now_secs = (app.now() / 1000).max(0) as u64;
    if let Some(snap) = active_limit_snapshot(app, c) {
        body = body.push(divider().edge(Edge::Line));
        let limit_title = format!("{} limits", snap.provider.company());
        let updated_meta = match snap.source.as_deref().filter(|s| !s.is_empty()) {
            Some(src) => format!("{src} · {}", format_age(snap.observed_at, now_secs)),
            None => format!("Updated {}", format_age(snap.observed_at, now_secs)),
        };
        body = body.push(
            row![
                text(limit_title).mono().size(10.5).letter_spacing(0.8).caps().role(Role::Text3),
                spacer(),
                text(updated_meta).size(11.0).role(Role::Text3),
            ]
            .align(Align::Center)
            .width(Fill),
        );
        for w in &snap.windows {
            let util = w.effective_utilization(now_secs);
            let role = limit_role(w, now_secs);
            let pct = (util * 100.0).round() as u64;
            let mut left: Vec<Element<Msg>> = vec![text(w.label.clone()).size(12.0).role(Role::Text2).into()];
            if w.effective_status(now_secs) == LimitStatus::Rejected {
                left.push(super::models::tag("Limit hit", Role::Danger));
            } else if w.is_using_overage && !w.is_expired(now_secs) {
                left.push(super::models::tag("Extra Usage", Role::Warning));
            }
            let right_val = match (w.remaining, w.limit) {
                (Some(rem), Some(lim)) if !w.is_expired(now_secs) => {
                    format!("{} / {} left", format_tokens(rem), format_tokens(lim))
                }
                _ => format!("{pct}%"),
            };
            let reset_text = w.resets_at.map(|r| format_countdown(r, now_secs));
            let mut right_items: Vec<Element<Msg>> = vec![text(right_val).mono().size(11.5).role(role).into()];
            if let Some(reset) = reset_text {
                right_items.push(text(format!("· {reset}")).size(11.0).role(Role::Text3).into());
            }
            body = body.push(
                column![
                    row![
                        row_of(left).spacing(6.0).align(Align::Center),
                        spacer(),
                        row_of(right_items).spacing(5.0).align(Align::Center),
                    ]
                    .align(Align::Center)
                    .width(Fill),
                    limit_bar(util, role),
                ]
                .spacing(4.0)
                .width(Fill),
            );
        }
        if let Some(url) = usage_settings_url(snap) {
            body = body.push(
                row![
                    button("Usage & Limits…")
                        .toolbar()
                        .on_press(Msg::Show(Page::Usage)),
                    spacer(),
                    button("Manage usage ↗")
                        .toolbar()
                        .on_press(Msg::OpenLink(url.to_owned()))
                        .tooltip(url),
                ]
                .width(Fill),
            );
        } else {
            body = body.push(
                row![
                    spacer(),
                    button("Usage & Limits…").toolbar().on_press(Msg::Show(Page::Usage)),
                ]
                .width(Fill),
            );
        }
    } else {
        body = body.push(divider().edge(Edge::Line)).push(
            row![
                spacer(),
                button("Usage & Limits…").toolbar().on_press(Msg::Show(Page::Usage)),
            ]
            .width(Fill),
        );
    }

    body.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_token_formatting() {
        assert_eq!(format_tokens(0), "0");
        assert_eq!(format_tokens(842), "842");
        assert_eq!(format_tokens(1_000), "1k");
        assert_eq!(format_tokens(4_820), "4.8k");
        assert_eq!(format_tokens(42_150), "42.2k");
        assert_eq!(format_tokens(128_000), "128k");
        assert_eq!(format_tokens(1_000_000), "1M");
        assert_eq!(format_tokens(1_250_000), "1.3M");
    }

    #[test]
    fn exact_token_formatting() {
        assert_eq!(format_exact(42), "42");
        assert_eq!(format_exact(4_820), "4,820");
        assert_eq!(format_exact(1_234_567), "1,234,567");
    }

    #[test]
    fn percentage_handles_tiny_non_zero_usage() {
        assert_eq!(format_pct(0, 1_000_000), "0%");
        assert_eq!(format_pct(1_200, 1_000_000), "<1%");
        assert_eq!(format_pct(120_000, 1_000_000), "12%");
    }
}
