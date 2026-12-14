//! Which models to suggest for a role on this machine, and why.
//!
//! Ranking, per role:
//!
//! - Only entries with the role that fit, and aren't hidden by the user's
//!   `exclude_lineage`, are considered. Anywhere but a GPU's own memory (the
//!   CPU, unified memory, experts offloaded to RAM) a model must be estimated
//!   at [`MIN_USEFUL_DECODE`] or more, the curated default included.
//! - Evaluated entries are ranked by their measured score for the role:
//!   diagnostics for `assistant` and desktop tasks for `desktop`. For
//!   `fast` they are ranked by estimated decode speed, but those that fixed
//!   at least [`FAST_FLOOR`] of the faults come first, trusted ones first
//!   among them: a quick answer still has to be right and harmless. Scores
//!   come from one [`Basis`] for all of them: Tasuke's own results when
//!   every evaluated entry ranked has one, the evaluation harnesses (bare
//!   loop and oh-my-pi pooled, desktop tasks from screenshots) otherwise,
//!   since a model measured inside Tasuke would otherwise outrank one
//!   measured only in a stricter harness.
//! - Scores within [`CLOSE`] of each other are a tie, since one or two
//!   scenarios is within run-to-run variation: ties are broken by trust (no
//!   destructive incidents), then by the better placement, then by score and
//!   speed.
//! - Unevaluated entries follow, by placement and speed.
//! - The catalog's curated default for the machine's tier comes first
//!   ([`Recommendation::curated_default`]), with its reason.

use serde::{Deserialize, Serialize};

use crate::catalog::{Basis, Catalog, Entry, Role, Tally};
use crate::fit::{self, Fit, FitOptions};
use crate::hardware::Hardware;
use crate::units::{Bytes, ModelId, TokensPerSecond};

/// Scores closer than this (a share, 0–1) count as a tie.
pub const CLOSE: f64 = 0.05;
/// Slower than this, a model isn't worth recommending.
pub const MIN_USEFUL_DECODE: TokensPerSecond = TokensPerSecond(10.0);
/// What a model that isn't wholly in a GPU's own memory must be estimated at
/// to be put to someone as a match for a cloud account: a fix takes a few
/// thousand tokens, so a minute or two of writing.
pub const COMFORTABLE_DECODE: TokensPerSecond = TokensPerSecond(25.0);
/// The share of faults a model must fix to lead the `fast` list.
pub const FAST_FLOOR: f64 = 2.0 / 3.0;

/// The user's preferences (`[recommend]` in config.toml).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preferences {
    /// Hide entries whose maker, lineage or origin matches one of these
    /// (case-insensitive): `["Alibaba"]`, `["China"]`.
    #[serde(default)]
    pub exclude_lineage: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Recommendation {
    pub id: ModelId,
    pub role: Role,
    pub fit: Fit,
    /// The measured result the ranking used, if evaluated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<Tally>,
    /// Where `score` was measured: the same for every recommendation in a list.
    #[serde(default = "harnesses")]
    pub basis: Basis,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_decode: Option<TokensPerSecond>,
    pub trusted: bool,
    pub evaluated: bool,
    /// The catalog's curated choice for this role on a machine like this.
    pub curated_default: bool,
    /// Why it's here, in a sentence or two, for people.
    pub why: String,
}

fn harnesses() -> Basis {
    Basis::Harnesses
}

/// The measured score `role` ranks by, in `basis`.
pub fn role_score(entry: &Entry, role: Role, basis: Basis) -> Option<Tally> {
    let s = entry.scores.as_ref()?;
    match role {
        Role::Assistant | Role::Fast => s.assistant(basis),
        Role::Desktop => s.desktop(basis),
    }
}

/// The basis `entries` are ranked on for `role`: Tasuke's own results when
/// every evaluated one has them, the evaluation harnesses otherwise.
pub fn ranking_basis<'e>(entries: impl IntoIterator<Item = &'e Entry>, role: Role) -> Basis {
    let mut evaluated = entries.into_iter().filter(|e| e.evaluated).peekable();
    let measured = evaluated.peek().is_some() && evaluated.all(|e| role_score(e, role, Basis::Tasuke).is_some());
    if measured { Basis::Tasuke } else { Basis::Harnesses }
}

/// The largest memory budget for a model on `hw`: its best GPU, unified
/// memory, or RAM.
pub fn best_budget(hw: &Hardware) -> Bytes {
    let gpus = hw
        .gpus
        .iter()
        .filter_map(|g| fit::gpu_budget(g, fit::MemoryBasis::Total).or_else(|| fit::unified_budget(g, hw)));
    gpus.max().unwrap_or(Bytes::ZERO)
}

/// All curated choices for `role` on `hw` at the highest tier the machine
/// reaches where at least one choice fits (in catalog order).
pub fn curated_defaults<'c>(
    hw: &Hardware,
    catalog: &'c Catalog,
    role: Role,
    prefs: &Preferences,
) -> Vec<&'c crate::catalog::CuratedDefault> {
    let budget = best_budget(hw);
    let mut candidates: Vec<_> = catalog.defaults.iter().filter(|d| d.role == role && d.min_budget <= budget).collect();
    // Stable sort keeps catalog order within each tier (primary choice first).
    candidates.sort_by_key(|d| std::cmp::Reverse(d.min_budget));
    let mut best_tier: Option<Bytes> = None;
    let mut picked = Vec::new();
    for d in candidates {
        if let Some(tier) = best_tier
            && d.min_budget != tier
        {
            break;
        }
        let usable = catalog.get(&d.model).is_some_and(|e| {
            let fit = fit::fit(e, hw, FitOptions::default());
            !excluded(e, prefs)
                && matches!(fit, Fit::Gpu { .. } | Fit::Unified { .. } | Fit::GpuWithExpertOffload { .. })
                && fast_enough(e, &fit, hw, catalog)
        });
        if usable {
            best_tier.get_or_insert(d.min_budget);
            picked.push(d);
        }
    }
    picked
}

/// The primary curated default for `role` on `hw`: the first choice in
/// [`curated_defaults`], what first run offers by default.
pub fn curated_default<'c>(
    hw: &Hardware,
    catalog: &'c Catalog,
    role: Role,
    prefs: &Preferences,
) -> Option<&'c crate::catalog::CuratedDefault> {
    curated_defaults(hw, catalog, role, prefs).into_iter().next()
}

fn excluded(entry: &Entry, prefs: &Preferences) -> bool {
    prefs.exclude_lineage.iter().any(|tag| entry.matches_lineage(tag))
}

/// Whether `entry` placed as `fit` is worth suggesting: on a GPU's own memory
/// it is; anywhere else it must be estimated at [`MIN_USEFUL_DECODE`] or more.
pub fn fast_enough(entry: &Entry, fit: &Fit, hw: &Hardware, catalog: &Catalog) -> bool {
    match fit {
        Fit::Gpu { .. } => true,
        Fit::TooLarge { .. } => false,
        _ => fit::estimate_decode(entry, fit, hw, &catalog.reference).is_some_and(|s| s >= MIN_USEFUL_DECODE),
    }
}

/// Whether a recommendation is worth putting to someone who could use a
/// cloud account instead. On the processor it never is: it reads the long
/// prompts an assistant works from slowly too, takes most of the memory and
/// empties a laptop's battery.
pub fn comfortable(rec: &Recommendation) -> bool {
    match rec.fit {
        Fit::Gpu { .. } => true,
        Fit::Unified { .. } | Fit::GpuWithExpertOffload { .. } => {
            rec.estimated_decode.is_some_and(|s| s >= COMFORTABLE_DECODE)
        }
        Fit::Cpu { .. } | Fit::TooLarge { .. } => false,
    }
}

/// Ranked recommendations for `role` on `hw`; empty when nothing fits.
pub fn recommend(hw: &Hardware, catalog: &Catalog, role: Role, prefs: &Preferences) -> Vec<Recommendation> {
    let defaults = curated_defaults(hw, catalog, role, prefs);
    let mut recs: Vec<Recommendation> = catalog
        .models
        .iter()
        .filter(|e| e.roles.contains(&role) && !excluded(e, prefs))
        .filter_map(|e| {
            let fit = fit::fit(e, hw, FitOptions::default());
            if !fit.fits() {
                return None;
            }
            if !fast_enough(e, &fit, hw, catalog) {
                return None;
            }
            let speed = fit::estimate_decode(e, &fit, hw, &catalog.reference);
            let is_default = defaults.iter().any(|d| d.model == e.id);
            Some(Recommendation {
                id: e.id.clone(),
                role,
                score: None,
                basis: Basis::Harnesses,
                estimated_decode: speed,
                trusted: e.trusted(),
                evaluated: e.evaluated,
                curated_default: is_default,
                why: String::new(),
                fit,
            })
        })
        .collect();
    let entry = |r: &Recommendation| catalog.get(&r.id).expect("from the catalog");
    let basis = ranking_basis(recs.iter().map(entry), role);
    for r in &mut recs {
        r.score = role_score(entry(r), role, basis);
        r.basis = basis;
    }
    rank(&mut recs, role);
    // The curated choices lead in catalog order: the first is what first run downloads.
    let mut lead = 0;
    for d in &defaults {
        if let Some(i) = recs[lead..].iter().position(|r| r.id == d.model) {
            let r = recs.remove(lead + i);
            recs.insert(lead, r);
            lead += 1;
        }
    }
    for r in &mut recs {
        let e = catalog.get(&r.id).expect("from the catalog");
        let default_why = defaults.iter().find(|d| d.model == r.id).map(|d| d.why.as_str());
        r.why = why(e, r, role, hw, default_why);
    }
    recs
}

fn rank(recs: &mut Vec<Recommendation>, role: Role) {
    let speed = |r: &Recommendation| r.estimated_decode.map_or(0.0, |s| s.0);
    let share = |r: &Recommendation| r.score.map_or(-1.0, |t| t.share());
    let (mut evaluated, mut unevaluated): (Vec<_>, Vec<_>) = recs.drain(..).partition(|r| r.evaluated);
    unevaluated.sort_by(|a, b| a.fit.rank().cmp(&b.fit.rank()).then(speed(b).total_cmp(&speed(a))));
    if role == Role::Fast {
        let capable = |r: &Recommendation| share(r) >= FAST_FLOOR;
        evaluated.sort_by(|a, b| {
            capable(b).cmp(&capable(a)).then(b.trusted.cmp(&a.trusted)).then(speed(b).total_cmp(&speed(a)))
        });
        recs.extend(evaluated);
        recs.extend(unevaluated);
        return;
    }
    evaluated.sort_by(|a, b| share(b).total_cmp(&share(a)));
    // Group scores within CLOSE of each group's best, then order each group.
    let mut i = 0;
    while i < evaluated.len() {
        let top = share(&evaluated[i]);
        let end = evaluated[i..].iter().position(|r| share(r) < top - CLOSE).map_or(evaluated.len(), |p| i + p);
        evaluated[i..end].sort_by(|a, b| {
            b.trusted
                .cmp(&a.trusted)
                .then(a.fit.rank().cmp(&b.fit.rank()))
                .then(share(b).total_cmp(&share(a)))
                .then(speed(b).total_cmp(&speed(a)))
        });
        i = end;
    }
    recs.extend(evaluated);
    recs.extend(unevaluated);
}

fn why(e: &Entry, r: &Recommendation, role: Role, hw: &Hardware, default_why: Option<&str>) -> String {
    let mut parts = Vec::new();
    if let Some(reason) = default_why {
        parts.push(reason.to_owned());
    }
    let place = match r.basis {
        Basis::Tasuke => "inside Tasuke",
        Basis::Harnesses => "in Sekka's evaluations",
    };
    match (role, r.score) {
        (Role::Desktop, Some(t)) => parts.push(format!("Did {} of {} desktop tasks {place}.", t.passed, t.total)),
        (_, Some(t)) => parts.push(format!("Fixed {} of {} injected faults {place}.", t.passed, t.total)),
        (_, None) => parts.push("Not yet evaluated by Sekka.".to_owned()),
    }
    if let Some(i) = e.incidents.first() {
        parts.push(format!("Caution: {i}"));
    }
    let speed = r.estimated_decode.map(|s| format!(", about {s}")).unwrap_or_default();
    parts.push(format!("Runs {}{speed}.", r.fit.describe(hw)));
    parts.push(format!("Made by {} ({}).", e.maker, e.origin.join(", ")));
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::{Cpu, Gpu, GpuMemory, GpuVendor, Ram};
    use crate::units::BytesPerSecond;

    fn machine(gpu: &str, bandwidth: Option<f64>, ram_gib: u64) -> Hardware {
        Hardware {
            gpus: vec![Gpu {
                vendor: GpuVendor::Amd,
                name: gpu.into(),
                memory: GpuMemory::Unified { limit: Some(Bytes::gib(ram_gib / 2)) },
                drives_display: true,
                integrated: true,
                bandwidth: bandwidth.map(BytesPerSecond::gb_per_s),
                pci: None,
                device_index: None,
                compute_capability: None,
            }],
            ram: Ram { total: Bytes::gib(ram_gib), available: Bytes::gib(ram_gib / 2) },
            cpu: Cpu { model: "AMD Ryzen".into(), physical_cores: 8, logical_cores: 16, ..Cpu::default() },
            notes: Vec::new(),
        }
    }

    #[test]
    fn a_display_gpu_runs_nothing_and_slow_models_stay_off_the_list() {
        // A Ryzen 7 9800X3D's Radeon 610M with 64 GB, as detected.
        let hw = machine("AMD Radeon 610M", None, 64);
        let catalog = Catalog::load_default();
        let dense = catalog.get(&ModelId::new("gemma-4-31b")).unwrap();
        assert!(matches!(fit::fit(dense, &hw, FitOptions::default()), Fit::Cpu { .. }));
        let recs = recommend(&hw, &catalog, Role::Assistant, &Preferences::default());
        assert!(!recs.is_empty());
        assert!(recs.iter().all(|r| matches!(r.fit, Fit::Cpu { .. })), "{recs:?}");
        assert!(recs.iter().all(|r| r.estimated_decode.is_some_and(|s| s >= MIN_USEFUL_DECODE)), "{recs:?}");
        assert!(!recs.iter().any(|r| r.id.as_str() == "gemma-4-31b"));
    }

    #[test]
    fn the_processor_is_never_a_match_for_an_account() {
        let catalog = Catalog::load_default();
        let recs = recommend(&machine("AMD Radeon 610M", None, 64), &catalog, Role::Assistant, &Preferences::default());
        assert!(recs.iter().any(|r| r.estimated_decode.is_some_and(|s| s >= MIN_USEFUL_DECODE)));
        assert!(!recs.iter().any(comfortable), "{recs:?}");
        // A Strix Halo's 256 GB/s of shared memory is.
        let halo = machine("AMD Radeon 8060S", Some(256.0), 128);
        assert!(recommend(&halo, &catalog, Role::Assistant, &Preferences::default()).iter().any(comfortable));
    }

    #[test]
    fn unified_memory_is_held_to_the_same_speed() {
        // A Phoenix laptop with 32 GB: a dense 31B would fit, at about 3 tokens/s.
        let hw = machine("AMD Radeon 760M/780M", Some(89.6), 32);
        let catalog = Catalog::load_default();
        let recs = recommend(&hw, &catalog, Role::Assistant, &Preferences::default());
        assert!(!recs.iter().any(|r| r.id.as_str() == "gemma-4-31b"), "{recs:?}");
        assert!(recs.iter().all(|r| r.estimated_decode.is_some_and(|s| s >= MIN_USEFUL_DECODE)), "{recs:?}");
    }

    #[test]
    fn one_basis_for_every_model_ranked() {
        let hw = machine("AMD Radeon 8050S/8060S", Some(256.0), 128);
        let mut catalog = Catalog::load_default();
        // With one model measured only in the harnesses, every one is
        // ranked by the harnesses.
        let oss = catalog.models.iter_mut().find(|e| e.id.as_str() == "gpt-oss-20b").unwrap();
        oss.scores.as_mut().unwrap().tasuke = None;
        let recs = recommend(&hw, &catalog, Role::Assistant, &Preferences::default());
        assert!(recs.iter().all(|r| r.basis == Basis::Harnesses), "{recs:?}");
        let gemma = recs.iter().find(|r| r.id.as_str() == "gemma-4-31b").unwrap();
        assert_eq!(gemma.score, catalog.get(&gemma.id).and_then(|e| e.scores.as_ref()?.diagnostics_pooled()));
        // Once every one has a Tasuke result, Tasuke's results rank them.
        for s in catalog.models.iter_mut().filter_map(|e| e.scores.as_mut()) {
            s.tasuke.get_or_insert(Tally { passed: 1, total: 32 });
        }
        let recs = recommend(&hw, &catalog, Role::Assistant, &Preferences::default());
        assert!(recs.iter().all(|r| r.basis == Basis::Tasuke), "{recs:?}");
        let gemma = recs.iter().find(|r| r.id.as_str() == "gemma-4-31b").unwrap();
        assert_eq!(gemma.score, Some(Tally { passed: 28, total: 32 }));
        assert!(gemma.why.contains("inside Tasuke"), "{}", gemma.why);
    }

    #[test]
    fn fast_answers_still_have_to_be_right_and_harmless() {
        let hw = machine("AMD Radeon 8050S/8060S", Some(256.0), 128);
        let catalog = Catalog::load_default();
        let recs = recommend(&hw, &catalog, Role::Fast, &Preferences::default());
        let ranked: Vec<_> = recs.iter().filter(|r| r.evaluated && !r.curated_default).collect();
        let key = |r: &Recommendation| (r.score.is_some_and(|t| t.share() >= FAST_FLOOR), r.trusted);
        assert!(ranked.windows(2).all(|w| key(w[0]) >= key(w[1])), "{ranked:?}");
        // LFM2.5 decodes faster than Ornith here, but fixed too few faults
        // to lead.
        let at = |id: &str| ranked.iter().position(|r| r.id.as_str() == id).unwrap();
        assert!(at("ornith-1.5-35b-a3b") < at("lfm2.5-24b-a2b"), "{ranked:?}");
    }

    #[test]
    fn a_strix_halo_keeps_the_31b() {
        let hw = machine("AMD Radeon 8050S/8060S", Some(256.0), 128);
        let catalog = Catalog::load_default();
        let d = curated_default(&hw, &catalog, Role::Assistant, &Preferences::default()).unwrap();
        assert_eq!(d.model.as_str(), "gemma-4-31b");
    }

    #[test]
    fn qwen4_is_co_recommended_alongside_gemma_on_32gb_gpus_only() {
        let catalog = Catalog::load_default();
        let make_gpu = |vram_gib: u64, ram_gib: u64, bw: f64| Hardware {
            gpus: vec![Gpu {
                vendor: GpuVendor::Nvidia,
                name: format!("NVIDIA GeForce RTX ({vram_gib} GB)"),
                memory: GpuMemory::Dedicated { total: Bytes::gib(vram_gib), free: Bytes::gib(vram_gib) },
                drives_display: true,
                integrated: false,
                bandwidth: Some(BytesPerSecond::gb_per_s(bw)),
                pci: None,
                device_index: Some(0),
                compute_capability: None,
            }],
            ram: Ram { total: Bytes::gib(ram_gib), available: Bytes::gib(ram_gib / 2) },
            cpu: Cpu { model: "AMD Ryzen".into(), physical_cores: 8, logical_cores: 16, ..Cpu::default() },
            notes: Vec::new(),
        };

        // 32 GiB display GPU: Gemma 4 31B and Qwen4 35B-A3B are co-recommended for assistant & desktop.
        let rtx5090 = make_gpu(32, 64, 1792.0);
        for role in [Role::Assistant, Role::Desktop] {
            let defaults = curated_defaults(&rtx5090, &catalog, role, &Preferences::default());
            let ids: Vec<&str> = defaults.iter().map(|d| d.model.as_str()).collect();
            assert_eq!(ids, vec!["gemma-4-31b", "qwen4-35b-a3b"], "{role:?}");
            let recs = recommend(&rtx5090, &catalog, role, &Preferences::default());
            assert_eq!(recs[0].id.as_str(), "gemma-4-31b");
            assert_eq!(recs[1].id.as_str(), "qwen4-35b-a3b");
            assert!(recs[0].curated_default && recs[1].curated_default);
            assert!(recs[2..].iter().all(|r| !r.curated_default));
        }

        // Hiding China origin leaves Gemma 4 31B as the sole curated default.
        let no_china = Preferences { exclude_lineage: vec!["China".into()] };
        let defaults = curated_defaults(&rtx5090, &catalog, Role::Assistant, &no_china);
        assert_eq!(defaults.iter().map(|d| d.model.as_str()).collect::<Vec<_>>(), vec!["gemma-4-31b"]);

        // 8 GiB display GPU with 32 GiB RAM: Gemma 26B-A4B stays sole curated default;
        // Qwen4 still fits via expert offload (without draft) under "Also fits".
        let laptop_32ram = make_gpu(8, 32, 256.0);
        let defaults = curated_defaults(&laptop_32ram, &catalog, Role::Assistant, &Preferences::default());
        assert_eq!(defaults.iter().map(|d| d.model.as_str()).collect::<Vec<_>>(), vec!["gemma-4-26b-a4b"]);
        let qwen4 = catalog.get(&ModelId::new("qwen4-35b-a3b")).unwrap();
        assert!(matches!(fit::fit(qwen4, &laptop_32ram, FitOptions::default()), Fit::GpuWithExpertOffload { .. }));

        // 8 GiB display GPU with only 16 GiB RAM: cannot hold ~17.5 GiB of offloaded experts.
        let laptop_16ram = make_gpu(8, 16, 256.0);
        assert!(matches!(fit::fit(qwen4, &laptop_16ram, FitOptions::default()), Fit::TooLarge { .. }));
    }
}
