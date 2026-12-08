//! Whether, and how, a catalog model fits this machine.
//!
//! A model needs its weights, the KV cache for its context, llama.cpp's
//! compute buffer and, for a vision model, the mmproj. The placements, in
//! order of preference:
//!
//! 1. **On a GPU** with dedicated memory, when all of it is within 92% of
//!    the GPU's memory, less 1.5 GiB on a GPU that drives a display.
//! 2. **On unified memory** (an APU, a GB10): the budget is RAM less 8 GiB,
//!    capped by what the driver lets the GPU map; only for integrated GPUs
//!    known to run models ([`unified_budget`]).
//! 3. **On a GPU with experts in RAM** (`-ncmoe N`): a mixture of experts
//!    whose dense part, KV and some layers' experts fit on the GPU, with the
//!    other layers' experts in system RAM. The fewest layers that fit are
//!    moved.
//! 4. **On the CPU**, in RAM less 8 GiB.
//!
//! Each placement first tries the requested context, then shrinks it (to a
//! multiple of 4K) down to the entry's minimum.
//!
//! # Draft heads
//!
//! A model with a draft head (Gemma 4's MTP heads) drafts tokens for
//! speculative decoding only when it fits whole on a dedicated GPU with the
//! draft beside it, at each context before it goes without: there it was
//! measured faster (1.4–1.7× on the RTX 5090). With experts in RAM it gained
//! nothing (each check of drafted tokens reads more experts from RAM) and
//! the draft takes GPU memory the experts would use; on unified memory it
//! hasn't been measured.
//!
//! # Free memory or total memory
//!
//! Recommendations plan against a GPU's *total* memory ([`MemoryBasis::Total`]),
//! not what is free at the moment: free memory changes with whatever else is
//! running (a game, Tasuke's own loaded model, another llama-server), and a
//! recommendation shouldn't. [`MemoryBasis::Free`] answers "would it load right
//! now" instead.
//!
//! # Compute buffer
//!
//! llama.cpp allocates a compute buffer for the graph's intermediate tensors,
//! sized by the micro-batch, the context and the vocabulary. Each catalog entry
//! records a working-memory allowance at the default context, calibrated
//! against process peaks after weights and KV: graph/vision scratch plus
//! allocator overhead. See catalog/README.md. [`COMPUTE_SCALE_PER_CONTEXT`]
//! grows it with longer contexts; larger micro-batches also need more scratch.

use serde::{Deserialize, Serialize};

use crate::catalog::{Architecture, Catalog, Entry, Reference};
use crate::hardware::{Gpu, GpuIndex, GpuMemory, Hardware};
use crate::units::{Bytes, BytesPerSecond, ContextTokens, ModelId, TokensPerSecond};

/// A model fits on a GPU when it needs at most this share of its memory.
pub const GPU_MARGIN: f64 = 0.92;
/// What a GPU that drives a display keeps back for the desktop.
pub const DISPLAY_RESERVE: Bytes = Bytes::mib(1536);
/// What unified memory and CPU placements leave to the rest of the system.
pub const SYSTEM_RESERVE: Bytes = Bytes::gib(8);
/// System RAM bandwidth assumed for speed estimates when it isn't known
/// (dual-channel DDR5, what llama.cpp achieves rather than the peak).
pub const ASSUMED_RAM_BANDWIDTH: BytesPerSecond = BytesPerSecond(60e9);
/// Share of memory bandwidth decode achieves, for models without a measured
/// speed (dense models on the RTX 5090 reach about 0.7).
pub const DECODE_EFFICIENCY: f64 = 0.6;
/// How much of the compute buffer grows with context beyond the default:
/// llama.cpp's attention scratch is proportional to the context.
pub const COMPUTE_SCALE_PER_CONTEXT: f64 = 0.5;
/// Conservative scratch growth across measured 512–2048 micro-batches.
pub const COMPUTE_SCALE_PER_UBATCH: f64 = 0.25;
/// Contexts are chosen in steps of this many tokens.
pub const CONTEXT_STEP: u32 = 4096;
/// The micro-batch: sliding-window caches hold this many tokens beyond the window.
pub const UBATCH: u32 = 512;
/// Logical prefill batch, distinct from concurrent requests (one in Tasuke).
pub const BATCH: u32 = 2048;
/// Bound host-side recurrent/SWA snapshots independently of the GPU KV pool.
pub const CONTEXT_CHECKPOINTS: u32 = 4;

/// The KV cache's element type. Tasuke runs q8_0, as the evaluations did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KvCacheType {
    F16,
    #[default]
    Q8_0,
}

impl KvCacheType {
    /// Bytes per element relative to f16 (q8_0: 34 bytes per 32 values).
    fn scale(self) -> f64 {
        match self {
            KvCacheType::F16 => 1.0,
            KvCacheType::Q8_0 => 34.0 / 64.0,
        }
    }

    pub fn llama_name(self) -> &'static str {
        match self {
            KvCacheType::F16 => "f16",
            KvCacheType::Q8_0 => "q8_0",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MemoryBasis {
    /// Plan against the GPU's total memory (recommendations).
    #[default]
    Total,
    /// Against what is free now (will it load right now?).
    Free,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FitOptions {
    /// The context wanted; the entry's default when `None`.
    pub context: Option<ContextTokens>,
    pub kv: KvCacheType,
    pub basis: MemoryBasis,
}

/// How many actual MoE layers' routed experts stay in system RAM. The server
/// translates this ordinal count into llama.cpp's block-index boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ExpertLayers(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Fit {
    Gpu {
        gpu: GpuIndex,
        ctx: ContextTokens,
        /// Everything on the GPU, the draft included when it's used.
        need: Bytes,
        budget: Bytes,
        /// Whether the entry's draft head drafts tokens here.
        #[serde(default)]
        draft: bool,
    },
    GpuWithExpertOffload {
        gpu: GpuIndex,
        ctx: ContextTokens,
        /// Physical prefill batch actually costed by the placement.
        #[serde(default = "default_ubatch")]
        ubatch: u32,
        cpu_expert_layers: ExpertLayers,
        gpu_need: Bytes,
        gpu_budget: Bytes,
        ram_need: Bytes,
        ram_budget: Bytes,
    },
    Unified {
        gpu: GpuIndex,
        ctx: ContextTokens,
        need: Bytes,
        budget: Bytes,
    },
    Cpu {
        ctx: ContextTokens,
        need: Bytes,
        budget: Bytes,
    },
    TooLarge {
        /// What it needs at its minimum context.
        needed: Bytes,
        /// The largest budget on this machine.
        available: Bytes,
    },
}

fn default_ubatch() -> u32 {
    UBATCH
}

impl Fit {
    pub fn fits(&self) -> bool {
        !matches!(self, Fit::TooLarge { .. })
    }

    pub fn context(&self) -> Option<ContextTokens> {
        match *self {
            Fit::Gpu { ctx, .. }
            | Fit::GpuWithExpertOffload { ctx, .. }
            | Fit::Unified { ctx, .. }
            | Fit::Cpu { ctx, .. } => Some(ctx),
            Fit::TooLarge { .. } => None,
        }
    }

    pub fn gpu(&self) -> Option<GpuIndex> {
        match *self {
            Fit::Gpu { gpu, .. } | Fit::GpuWithExpertOffload { gpu, .. } | Fit::Unified { gpu, .. } => Some(gpu),
            _ => None,
        }
    }

    /// Preference order of placements: lower is better.
    pub fn rank(&self) -> u8 {
        match self {
            Fit::Gpu { .. } => 0,
            Fit::Unified { .. } => 1,
            Fit::GpuWithExpertOffload { .. } => 2,
            Fit::Cpu { .. } => 3,
            Fit::TooLarge { .. } => 4,
        }
    }

    /// In words, for people: "fits on the RTX 5090 with 64K of context".
    pub fn describe(&self, hw: &Hardware) -> String {
        let gpu_name = |g: GpuIndex| hw.gpu(g).map(|g| g.name.clone()).unwrap_or_else(|| "the GPU".to_owned());
        match *self {
            Fit::Gpu { gpu, ctx, need, draft, .. } => format!(
                "on the {} ({need}), {ctx} context{}",
                gpu_name(gpu),
                if draft { ", with its draft head" } else { "" }
            ),
            Fit::GpuWithExpertOffload { gpu, ctx, cpu_expert_layers, gpu_need, ram_need, .. } => format!(
                "on the {} ({gpu_need}) with {} layers' experts in RAM ({ram_need}), {ctx} context",
                gpu_name(gpu),
                cpu_expert_layers.0
            ),
            Fit::Unified { gpu, ctx, need, .. } => {
                format!("in unified memory on the {} ({need}), {ctx} context", gpu_name(gpu))
            }
            Fit::Cpu { ctx, need, .. } => format!("on the CPU in RAM ({need}), {ctx} context"),
            Fit::TooLarge { needed, available } => format!("too large: needs {needed}, this machine has {available}"),
        }
    }
}

/// One entry's fit, as [`Catalog::fits`] lists them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelFit {
    pub id: ModelId,
    pub fit: Fit,
    /// Rough single-stream decode speed in this placement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_decode: Option<TokensPerSecond>,
}

/// What an entry needs, by part, at a context.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Need {
    pub weights: Bytes,
    pub kv: Bytes,
    pub compute: Bytes,
    pub mmproj: Bytes,
}

impl Need {
    pub fn total(&self) -> Bytes {
        self.weights + self.kv + self.compute + self.mmproj
    }
}

/// The memory an entry needs at `ctx`.
pub fn need(entry: &Entry, ctx: ContextTokens, kv: KvCacheType) -> Need {
    need_with_batch(entry, ctx, kv, UBATCH)
}

/// Memory at a physical prefill batch. The catalog's compute allowance is
/// calibrated at 512; larger batches conservatively scale that allowance.
/// Smaller batches retain it: vision and recurrent buffers do not all shrink.
pub fn need_with_batch(entry: &Entry, ctx: ContextTokens, kv: KvCacheType, ubatch: u32) -> Need {
    let spec = entry.kv;
    let full = (spec.per_token * ctx).scale(kv.scale());
    // llama_kv_cache_iswa pads its window + micro-batch pool to 256 cells.
    let cells = ctx.0.min(spec.swa_window.0.saturating_add(ubatch));
    let swa_tokens = ContextTokens(cells.saturating_add(255) / 256 * 256);
    let swa = (spec.swa_per_token * swa_tokens).scale(kv.scale());
    let default = entry.context.default.0.max(1) as f64;
    let grow = 1.0 + COMPUTE_SCALE_PER_CONTEXT * ((ctx.0 as f64 / default) - 1.0).max(0.0);
    let batch_grow = 1.0 + COMPUTE_SCALE_PER_UBATCH * (f64::from(ubatch) / f64::from(UBATCH) - 1.0).max(0.0);
    Need {
        weights: entry.weights_size(),
        kv: full + swa + spec.recurrent,
        compute: entry.compute_buffer.scale(grow * batch_grow),
        mmproj: entry.mmproj().map(|f| f.size).unwrap_or_default(),
    }
}

/// Partial context checkpoints live in host RAM. Full-attention KV is not
/// included in llama.cpp's PARTIAL_ONLY snapshots. Reserve the SWA window and
/// recurrent state per checkpoint, plus a small allowance for metadata.
pub fn host_checkpoint_budget(entry: &Entry, ctx: ContextTokens, kv: KvCacheType) -> Bytes {
    let window = ContextTokens(ctx.0.min(entry.kv.swa_window.0));
    let partial = (entry.kv.swa_per_token * window).scale(kv.scale()) + entry.kv.recurrent;
    if partial == Bytes::ZERO { Bytes::ZERO } else { (partial + Bytes::mib(1)).scale(f64::from(CONTEXT_CHECKPOINTS)) }
}

/// The expert-offload presets may choose a larger physical prefill batch.
/// Planning must include it, rather than costing 512 and launching 2048.
pub fn offload_ubatch(entry: &Entry) -> u32 {
    entry
        .offload_args
        .iter()
        .enumerate()
        .filter_map(|(i, arg)| {
            let (key, value) = match arg.split_once('=') {
                Some(pair) => pair,
                None => (arg.as_str(), entry.offload_args.get(i + 1)?.as_str()),
            };
            matches!(key, "-ub" | "--ubatch-size").then(|| value.parse::<u32>().ok()).flatten()
        })
        .last()
        .unwrap_or(UBATCH)
        .max(1)
}

/// A draft head's measured allowance, including its own context growth.
pub fn draft_need(entry: &Entry, ctx: ContextTokens) -> Option<Bytes> {
    entry
        .draft
        .as_ref()
        .map(|d| d.memory + d.growth_per_token * ContextTokens(ctx.0.saturating_sub(entry.context.default.0)))
}

/// Estimated largest context that keeps weights and KV in this memory budget.
/// `extra` costs a draft or host checkpoints at each candidate context; it must
/// be monotone, like the model's own allocation. This is an allocation estimate,
/// not a speed promise; the caller must label unmeasured hardware accordingly.
pub fn resident_context_limit(
    entry: &Entry,
    budget: Bytes,
    kv: KvCacheType,
    ubatch: u32,
    extra: impl Fn(ContextTokens) -> Bytes,
) -> Option<ContextTokens> {
    let mut lo = 0;
    let mut hi = entry.context.max.0 / CONTEXT_STEP;
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let ctx = ContextTokens(mid * CONTEXT_STEP);
        if need_with_batch(entry, ctx, kv, ubatch).total() + extra(ctx) <= budget {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let ctx = ContextTokens(lo * CONTEXT_STEP);
    (ctx >= entry.context.min).then_some(ctx)
}

/// The contexts to try, largest first: the wanted one, then down to the minimum.
fn contexts(entry: &Entry, wanted: ContextTokens) -> impl Iterator<Item = ContextTokens> {
    let wanted = wanted.clamp(entry.context.min, entry.context.max);
    let min = entry.context.min;
    let mut next = Some(wanted);
    std::iter::from_fn(move || {
        let c = next?;
        let lower = (c.0.saturating_sub(1) / CONTEXT_STEP) * CONTEXT_STEP;
        // Halve quickly at first, then step: 128K, 64K, 32K, 28K…
        let halved = (c.0 / 2 / CONTEXT_STEP) * CONTEXT_STEP;
        let step = if halved >= min.0 && halved > 32 * 1024 { halved } else { lower };
        next = (step >= min.0 && step < c.0).then_some(ContextTokens(step));
        Some(c)
    })
}

/// A GPU's budget under `basis`.
pub fn gpu_budget(gpu: &Gpu, basis: MemoryBasis) -> Option<Bytes> {
    match gpu.memory {
        GpuMemory::Dedicated { total, free } => Some(match basis {
            MemoryBasis::Total => {
                total.scale(GPU_MARGIN) - if gpu.drives_display { DISPLAY_RESERVE } else { Bytes::ZERO }
            }
            // Free memory already excludes what the desktop uses now.
            MemoryBasis::Free => free.scale(GPU_MARGIN),
        }),
        _ => None,
    }
}

/// Unified memory's budget: RAM less the system reserve, capped by the GPU's
/// mapping limit. Only GPUs whose bandwidth is known (a Strix Halo, a GB10)
/// have one: an unknown integrated GPU may be a display GPU, like desktop
/// Ryzens' Radeon 610M, which runs models at half the processor's speed
/// (see `hardware::AMD_INTEGRATED`), so models run on the processor.
pub fn unified_budget(gpu: &Gpu, hw: &Hardware) -> Option<Bytes> {
    match gpu.memory {
        GpuMemory::Unified { limit } if gpu.bandwidth.is_some() => {
            let ram = hw.ram.total - SYSTEM_RESERVE;
            Some(limit.map_or(ram, |l| l.min(ram)))
        }
        _ => None,
    }
}

pub fn ram_budget(hw: &Hardware) -> Bytes {
    hw.ram.total - SYSTEM_RESERVE
}

/// How `entry` fits `hw`.
pub fn fit(entry: &Entry, hw: &Hardware, opts: FitOptions) -> Fit {
    let wanted = opts.context.unwrap_or(entry.context.default);
    // Dedicated GPUs, largest budget first.
    let mut dedicated: Vec<(GpuIndex, Bytes)> =
        hw.gpus.iter().enumerate().filter_map(|(i, g)| gpu_budget(g, opts.basis).map(|b| (GpuIndex(i), b))).collect();
    dedicated.sort_by_key(|&(_, b)| std::cmp::Reverse(b));
    let unified: Vec<(GpuIndex, Bytes)> =
        hw.gpus.iter().enumerate().filter_map(|(i, g)| unified_budget(g, hw).map(|b| (GpuIndex(i), b))).collect();
    let ram = ram_budget(hw);

    for ctx in contexts(entry, wanted) {
        let n = need(entry, ctx, opts.kv).total();
        if let Some(with_draft) = draft_need(entry, ctx).map(|d| n + d)
            && let Some(&(gpu, budget)) = dedicated.iter().find(|&&(_, b)| with_draft <= b)
        {
            return Fit::Gpu { gpu, ctx, need: with_draft, budget, draft: true };
        }
        if let Some(&(gpu, budget)) = dedicated.iter().find(|&&(_, b)| n <= b) {
            return Fit::Gpu { gpu, ctx, need: n, budget, draft: false };
        }
        let shared = n + host_checkpoint_budget(entry, ctx, opts.kv);
        if let Some(&(gpu, budget)) = unified.iter().find(|&&(_, b)| shared <= b) {
            return Fit::Unified { gpu, ctx, need: shared, budget };
        }
    }
    if let Architecture::Moe { expert_layers, .. } = entry.architecture
        && expert_layers > 0
    {
        for ctx in contexts(entry, wanted) {
            for ubatch in [offload_ubatch(entry), UBATCH] {
                let parts = need_with_batch(entry, ctx, opts.kv, ubatch);
                let n = parts.total();
                for &(gpu, gpu_budget) in &dedicated {
                    // The fewest layers that bring the GPU part within budget.
                    let Some(layers) = (1..=expert_layers)
                        .find(|&layers| n.saturating_sub(entry.expert_bytes_for(layers)) <= gpu_budget)
                    else {
                        continue;
                    };
                    let moved = entry.expert_bytes_for(layers);
                    // llama.cpp keeps a host copy of the compute buffer for the CPU part.
                    let ram_need = moved + parts.compute.scale(0.5) + host_checkpoint_budget(entry, ctx, opts.kv);
                    if ram_need <= ram {
                        return Fit::GpuWithExpertOffload {
                            gpu,
                            ctx,
                            ubatch,
                            cpu_expert_layers: ExpertLayers(layers),
                            gpu_need: n - moved,
                            gpu_budget,
                            ram_need,
                            ram_budget: ram,
                        };
                    }
                }
            }
        }
    }
    for ctx in contexts(entry, wanted) {
        // No mmproj offload and no GPU compute buffer, but the CPU needs one too.
        let n = need(entry, ctx, opts.kv).total() + host_checkpoint_budget(entry, ctx, opts.kv);
        if n <= ram {
            return Fit::Cpu { ctx, need: n, budget: ram };
        }
    }
    let resident = need(entry, entry.context.min, opts.kv).total();
    let shared = resident + host_checkpoint_budget(entry, entry.context.min, opts.kv);
    // Describe the requirement for the same placement as the displayed
    // budget. Otherwise a RAM-only machine could say "too large" while
    // showing a GPU-only requirement smaller than its available RAM.
    let (available, needed) = dedicated
        .iter()
        .map(|&(_, budget)| (budget, resident))
        .chain(unified.iter().map(|&(_, budget)| (budget, shared)))
        .chain([(ram, shared)])
        .max_by_key(|&(budget, _)| budget)
        .unwrap();
    Fit::TooLarge { needed, available }
}

/// Rough single-stream decode speed of `entry` placed as `fit`. Measured
/// speeds scale with memory bandwidth from the reference GPU; models without a
/// measurement get bandwidth × [`DECODE_EFFICIENCY`] over the bytes read per
/// token. `None` when a bandwidth on the way isn't known.
pub fn estimate_decode(entry: &Entry, fit: &Fit, hw: &Hardware, reference: &Reference) -> Option<TokensPerSecond> {
    let reference_bw = BytesPerSecond::gb_per_s(reference.bandwidth_gb_s);
    let active = entry.weights_size().scale(entry.architecture.active_fraction());
    let from_bandwidth = |bw: BytesPerSecond| -> TokensPerSecond {
        match &entry.speed {
            Some(s) => TokensPerSecond(s.decode.0 * (bw.0 / reference_bw.0).min(1.0) as f32),
            None => TokensPerSecond((bw.0 * DECODE_EFFICIENCY / active.0.max(1) as f64) as f32),
        }
    };
    let gpu_bw = |g: GpuIndex| hw.gpu(g).and_then(|g| g.bandwidth);
    let speedup = |drafting: bool| match (&entry.draft, drafting) {
        (Some(d), true) => d.speedup as f32,
        _ => 1.0,
    };
    match *fit {
        Fit::Gpu { gpu, draft, .. } => gpu_bw(gpu).map(from_bandwidth).map(|t| TokensPerSecond(t.0 * speedup(draft))),
        Fit::Unified { gpu, .. } => gpu_bw(gpu).map(from_bandwidth),
        Fit::GpuWithExpertOffload { gpu, cpu_expert_layers, .. } => {
            let gpu_bw = gpu_bw(gpu)?;
            // Per token, the active share of the moved experts is read from RAM.
            let moved = entry.expert_bytes_for(cpu_expert_layers.0).0 as f64;
            let ram_bytes = moved * entry.architecture.expert_read_fraction();
            let gpu_bytes = (active.0 as f64 - ram_bytes).max(0.0);
            let secs =
                gpu_bytes / (gpu_bw.0 * DECODE_EFFICIENCY) + ram_bytes / (ASSUMED_RAM_BANDWIDTH.0 * DECODE_EFFICIENCY);
            Some(TokensPerSecond((1.0 / secs) as f32))
        }
        Fit::Cpu { .. } => {
            Some(TokensPerSecond((ASSUMED_RAM_BANDWIDTH.0 * DECODE_EFFICIENCY / active.0.max(1) as f64) as f32))
        }
        Fit::TooLarge { .. } => None,
    }
}

impl Catalog {
    /// Every entry's fit on `hw`, in catalog order.
    pub fn fits(&self, hw: &Hardware) -> Vec<ModelFit> {
        self.fits_with(hw, FitOptions::default())
    }

    pub fn fits_with(&self, hw: &Hardware, opts: FitOptions) -> Vec<ModelFit> {
        self.models
            .iter()
            .map(|e| {
                let fit = fit(e, hw, opts);
                ModelFit { id: e.id.clone(), estimated_decode: estimate_decode(e, &fit, hw, &self.reference), fit }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::{Cpu, GpuVendor, Ram};
    use crate::units::ModelId;

    fn nvidia(name: &str, total: Bytes, gb_s: f64, drives_display: bool) -> Hardware {
        Hardware {
            gpus: vec![Gpu {
                vendor: GpuVendor::Nvidia,
                name: name.into(),
                memory: GpuMemory::Dedicated { total, free: total },
                drives_display,
                integrated: false,
                bandwidth: Some(BytesPerSecond::gb_per_s(gb_s)),
                pci: None,
                device_index: Some(0),
                compute_capability: None,
            }],
            ram: Ram { total: Bytes::gib(32), available: Bytes::gib(16) },
            cpu: Cpu { model: "AMD Ryzen".into(), physical_cores: 8, logical_cores: 16, ..Cpu::default() },
            notes: Vec::new(),
        }
    }

    #[test]
    fn a_draft_head_drafts_only_beside_a_model_whole_on_the_gpu() {
        let catalog = Catalog::load_default();
        let gemma = catalog.get(&ModelId::new("gemma-4-31b")).unwrap();
        let draft = gemma.draft.as_ref().unwrap();
        // An RTX 5090 that drives the display: the 31B and its draft fit.
        let hw = nvidia("NVIDIA GeForce RTX 5090", Bytes::gib(32), 1792.0, true);
        let f = fit(gemma, &hw, FitOptions::default());
        let Fit::Gpu { draft: true, need: with_draft, ctx, .. } = f else { panic!("{f:?}") };
        assert_eq!(ctx, gemma.context.default);
        assert_eq!(with_draft, need(gemma, ctx, KvCacheType::Q8_0).total() + draft.memory);
        let speed = estimate_decode(gemma, &f, &hw, &catalog.reference).unwrap();
        assert!((speed.0 - 70.0 * draft.speedup as f32).abs() < 1.0, "{speed:?}");

        // Room for the model at its default context but not for the draft
        // too: the context stays and the draft goes.
        let n = need(gemma, gemma.context.default, KvCacheType::Q8_0).total();
        let total = Bytes(((n.0 + draft.memory.0 / 2) as f64 / GPU_MARGIN) as u64);
        let hw = nvidia("NVIDIA RTX A5000", total, 768.0, false);
        let f = fit(gemma, &hw, FitOptions::default());
        assert!(matches!(f, Fit::Gpu { draft: false, ctx, .. } if ctx == gemma.context.default), "{f:?}");
        let speed = estimate_decode(gemma, &f, &hw, &catalog.reference).unwrap();
        assert!(speed.0 < 70.0, "{speed:?}");
    }

    #[test]
    fn no_draft_with_experts_in_ram() {
        let catalog = Catalog::load_default();
        let gemma = catalog.get(&ModelId::new("gemma-4-26b-a4b")).unwrap();
        assert!(gemma.draft.is_some());
        // An 8 GB laptop GPU that drives its screen.
        let hw = nvidia("NVIDIA GeForce RTX 4060 Laptop GPU", Bytes::gib(8), 256.0, true);
        let f = fit(gemma, &hw, FitOptions::default());
        assert!(matches!(f, Fit::GpuWithExpertOffload { .. }), "{f:?}");
    }

    #[test]
    fn longer_context_drops_a_draft_that_would_overflow_its_budget() {
        let catalog = Catalog::load_default();
        let mut e = catalog.get(&ModelId::new("gemma-4-31b")).unwrap().clone();
        e.draft.as_mut().unwrap().growth_per_token = crate::units::BytesPerToken(8192);
        let ctx = ContextTokens(131072);
        let base = need(&e, ctx, KvCacheType::Q8_0).total();
        let at_default = e.draft.as_ref().unwrap().memory;
        let at_long = draft_need(&e, ctx).unwrap();
        let between = base + at_default + (at_long - at_default).scale(0.5);
        let hw = nvidia("test GPU", Bytes((between.0 as f64 / GPU_MARGIN) as u64), 768.0, false);
        let f = fit(&e, &hw, FitOptions { context: Some(ctx), ..FitOptions::default() });
        assert!(matches!(f, Fit::Gpu { draft: false, ctx: actual, .. } if actual == ctx), "{f:?}");
        let hw = nvidia("larger test GPU", Bytes(((base + at_long).0 as f64 / GPU_MARGIN).ceil() as u64), 768.0, false);
        let f = fit(&e, &hw, FitOptions { context: Some(ctx), ..FitOptions::default() });
        assert!(
            matches!(f, Fit::Gpu { draft: true, need, budget, ctx: actual, .. }
            if actual == ctx && need == base + at_long && need <= budget),
            "{f:?}"
        );
    }

    #[test]
    fn gemma_geometry_matches_the_pinned_runtime_allocations() {
        let catalog = Catalog::load_default();
        let small = catalog.get(&ModelId::new("gemma-4-12b")).unwrap();
        let large = catalog.get(&ModelId::new("gemma-4-31b")).unwrap();
        // llama.cpp build 11960: full cache plus padded SWA cache, q8_0.
        let ctx = ContextTokens(32768);
        assert_eq!(need(small, ctx, KvCacheType::Q8_0).kv, Bytes::mib(527));
        assert_eq!(need_with_batch(small, ctx, KvCacheType::Q8_0, 128).kv, Bytes(4845 * 1024 * 1024 / 10));
        assert_eq!(need(large, ctx, KvCacheType::Q8_0).kv, Bytes(19975 * 1024 * 1024 / 10));
        // Four partial SWA snapshots, each ~425 MiB in the runtime log.
        assert_eq!(host_checkpoint_budget(large, ctx, KvCacheType::Q8_0), Bytes::mib(1704));
        assert!(
            need_with_batch(small, ctx, KvCacheType::Q8_0, 2048).total() > need(small, ctx, KvCacheType::Q8_0).total()
        );
    }

    #[test]
    fn memory_ceiling_stays_inside_budget_and_counts_draft() {
        let catalog = Catalog::load_default();
        let mut e = catalog.get(&ModelId::new("gemma-4-31b")).unwrap().clone();
        // Synthetic growth makes this check independent of catalog calibration.
        e.draft.as_mut().unwrap().growth_per_token = crate::units::BytesPerToken(8192);
        let ctx = ContextTokens(131072);
        let extra = |c| draft_need(&e, c).unwrap();
        assert!(extra(ctx) > extra(e.context.default));
        let budget = need(&e, ctx, KvCacheType::Q8_0).total() + extra(ctx);
        assert_eq!(resident_context_limit(&e, budget, KvCacheType::Q8_0, UBATCH, extra), Some(ctx));
        let lower = resident_context_limit(&e, budget - Bytes(1), KvCacheType::Q8_0, UBATCH, extra).unwrap();
        assert!(lower < ctx);
        assert!(need(&e, lower, KvCacheType::Q8_0).total() + extra(lower) <= budget - Bytes(1));
    }

    #[test]
    fn resident_estimates_cover_measured_cuda_peaks() {
        // RTX 5090 and RTX PRO 6000, build 11960, q8 KV, one slot. Include image encoding,
        // larger batches and 128K allocation, not just the server's graph log.
        // Raw evidence: docs/agent-evals/data/2026-11-11-small-models/memory.jsonl.
        let catalog = Catalog::load_default();
        for (id, ctx, ubatch, peak_mib) in [
            ("gemma-4-12b", 32768, 512, 7804),
            ("gemma-4-12b", 32768, 2048, 8412),
            ("gemma-4-12b", 131072, 512, 8790),
            ("gemma-4-12b", 65536, 512, 8114),
            ("gemma-4-31b", 32768, 512, 21368),
            ("gemma-4-31b", 32768, 2048, 22188),
            ("gemma-4-31b", 131072, 512, 26104),
            ("qwen3.5-9b", 32768, 512, 7608),
            ("qwen3.5-9b", 32768, 2048, 7732),
            ("qwen3.5-9b", 65536, 512, 8100),
            ("qwen3.8-27b", 32768, 2048, 24632),
            ("qwen3.8-27b", 131072, 512, 27964),
            ("gemma-4-26b-a4b", 32768, 512, 16786),
            ("gemma-4-26b-a4b", 131072, 512, 18020),
        ] {
            let e = catalog.get(&ModelId::new(id)).unwrap();
            let estimate = need_with_batch(e, ContextTokens(ctx), KvCacheType::Q8_0, ubatch).total();
            assert!(estimate >= Bytes::mib(peak_mib), "{id} c{ctx} u{ubatch}: {estimate} < {peak_mib} MiB");
        }
        // The wx 64K screenshot probe with 28 expert layers in RAM exposed
        // a larger working allocation than the full-GPU graph log implied.
        for (id, ctx, ubatch, layers, peak_mib) in [
            ("gemma-4-26b-a4b", 65536, 512, 28, 5974),
            ("nemotron-3.5-lightning", 32768, 512, 17, 7302),
            ("nemotron-3.5-lightning", 32768, 2048, 17, 7638),
        ] {
            let e = catalog.get(&ModelId::new(id)).unwrap();
            let estimate =
                need_with_batch(e, ContextTokens(ctx), KvCacheType::Q8_0, ubatch).total() - e.expert_bytes_for(layers);
            assert!(estimate >= Bytes::mib(peak_mib), "{id} {layers} CPU expert layers: {estimate} < {peak_mib} MiB");
        }
    }

    #[test]
    fn uneven_expert_sizes_use_prefix_bytes_instead_of_an_average() {
        let mut e = Catalog::load_default().get(&ModelId::new("gemma-4-26b-a4b")).unwrap().clone();
        e.architecture = Architecture::Moe {
            total: crate::units::BillionParams(26.0),
            active: crate::units::BillionParams(4.0),
            expert_layers: 3,
            expert_bytes: Bytes::mib(900),
            experts: Some(128),
            experts_used: Some(8),
        };
        e.expert_layout = [(2, 100), (5, 100), (9, 700)]
            .into_iter()
            .map(|(block, mib)| crate::ExpertLayer { block, bytes: Bytes::mib(mib) })
            .collect();
        e.offload_args.clear();
        e.context.min = e.context.default;
        let n = need(&e, e.context.default, KvCacheType::Q8_0).total();
        let budget = n - Bytes::mib(500);
        let hw = nvidia("test GPU", Bytes((budget.0 as f64 / GPU_MARGIN) as u64), 256.0, false);
        let f = fit(&e, &hw, FitOptions::default());
        assert!(
            matches!(f, Fit::GpuWithExpertOffload { cpu_expert_layers: ExpertLayers(3), gpu_need, .. }
            if gpu_need == n - Bytes::mib(900)),
            "{f:?}"
        );
        assert_eq!(e.cpu_moe_boundary(3), 10);
    }

    #[test]
    fn offload_batch_accepts_both_argument_forms_and_the_last_override() {
        let catalog = Catalog::load_default();
        let mut entry = catalog.get(&ModelId::new("gemma-4-26b-a4b")).unwrap().clone();
        entry.offload_args = vec!["--ubatch-size=1024".into()];
        assert_eq!(offload_ubatch(&entry), 1024);
        entry.offload_args = vec!["-ub".into(), "2048".into(), "--ubatch-size=256".into()];
        assert_eq!(offload_ubatch(&entry), 256);
    }

    #[test]
    fn too_large_on_ram_reports_the_checkpoint_requirement_too() {
        let catalog = Catalog::load_default();
        let e = catalog.get(&ModelId::new("gemma-4-12b")).unwrap();
        let mut hw = nvidia("unused", Bytes::gib(8), 256.0, false);
        hw.gpus.clear();
        hw.ram.total = Bytes::gib(16);
        let Fit::TooLarge { needed, available } = fit(e, &hw, FitOptions::default()) else {
            panic!("16 GiB RAM must leave room for both the system and checkpoints");
        };
        assert!(needed > available);
        assert_eq!(available, Bytes::gib(8));
    }
}
