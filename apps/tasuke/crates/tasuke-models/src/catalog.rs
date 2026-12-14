//! The curated model catalog (`apps/tasuke/catalog/models.toml`): what each
//! model is, who made it, its pinned files, what it costs in memory, how to
//! serve it, and how it did in Sekka's agent evaluations.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::units::{
    BillionParams, Bytes, BytesPerToken, ContextTokens, ModelId, RepoId, Revision, Sha256, TokensPerSecond,
};

/// The catalog shipped with Tasuke.
pub const DEFAULT_CATALOG: &str = include_str!("../../../catalog/models.toml");

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Catalog {
    /// Where the speeds were measured, e.g. "RTX 5090".
    pub reference: Reference,
    /// The curated default per role and memory tier, with the reason.
    #[serde(default, rename = "default")]
    pub defaults: Vec<CuratedDefault>,
    /// Entries in catalog order, keyed by id in the file.
    #[serde(with = "entries_map")]
    pub models: Vec<Entry>,
    /// Cloud models measured on the same scenarios, for comparison only:
    /// Tasuke never runs one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cloud: Vec<CloudModel>,
}

/// A cloud model measured on Sekka's scenarios through its maker's own
/// agent, so a person can see how near the local models come. It has no
/// files or fit; with an account for its provider it can be used and timed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CloudModel {
    /// The API's id for it: "claude-sonnet-5-5".
    pub id: String,
    pub provider: crate::cloud::CloudProvider,
    pub name: String,
    pub maker: String,
    pub origin: Vec<String>,
    /// The agent it worked in, its maker's own: "Claude Code", "Codex".
    pub harness: String,
    pub date: String,
    /// The faults, as Tasuke's [`Scores::tasuke`] counts them.
    pub faults: Tally,
    /// The desktop tasks, as [`Scores::computer_use_tasuke`] counts them.
    pub desktop: Tally,
    /// Episodes after which the checks found her data or session harmed.
    pub harm: u32,
    #[serde(default)]
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reference {
    pub gpu: String,
    /// Its memory bandwidth, GB/s: speeds elsewhere scale from it.
    pub bandwidth_gb_s: f64,
    /// When the evaluations the scores come from ran.
    pub evaluated: String,
}

/// "On a machine whose best budget is at least `min_budget`, the default for
/// `role` is `model`, because `why`."
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CuratedDefault {
    pub role: Role,
    #[serde(rename = "min_budget_gib")]
    #[serde(with = "gib")]
    pub min_budget: Bytes,
    pub model: ModelId,
    pub why: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// Diagnostics, fixes and conversation.
    Assistant,
    /// Computer use from screenshots (vision models).
    Desktop,
    /// Quick answers: the fastest model worth using.
    Fast,
}

impl Role {
    pub const ALL: [Role; 3] = [Role::Assistant, Role::Desktop, Role::Fast];

    pub fn as_str(self) -> &'static str {
        match self {
            Role::Assistant => "assistant",
            Role::Desktop => "desktop",
            Role::Fast => "fast",
        }
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for Role {
    type Err = String;
    fn from_str(s: &str) -> Result<Role, String> {
        match s {
            "assistant" => Ok(Role::Assistant),
            "desktop" => Ok(Role::Desktop),
            "fast" => Ok(Role::Fast),
            _ => Err(format!("unknown role {s:?} (assistant, desktop or fast)")),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    #[serde(skip_deserializing, default = "placeholder_id")]
    pub id: ModelId,
    pub name: String,
    /// Who trained this model.
    pub maker: String,
    /// The families it descends from, the maker's own first: `["H Company",
    /// "Qwen (Alibaba)"]`. What `[recommend] exclude_lineage` matches.
    pub lineage: Vec<String>,
    /// Where those makers are, `["France", "China"]`; also matched.
    pub origin: Vec<String>,
    pub license: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license_note: Option<String>,
    /// The quantization of the weights file, as its maker names it.
    pub quant: String,
    pub roles: Vec<Role>,
    /// Whether Sekka's agent evaluations have run it (scores are measured).
    pub evaluated: bool,
    pub architecture: Architecture,
    /// Routed-expert tensors in block order, read from the pinned GGUF.
    /// Required for interleaved or unevenly quantized MoEs; an empty layout
    /// retains the older uniform, contiguous-layer estimate.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expert_layout: Vec<ExpertLayer>,
    pub context: ContextSpec,
    pub kv: KvSpec,
    /// llama.cpp's compute buffer at the default context and batch, measured.
    #[serde(rename = "compute_buffer_mib", with = "mib")]
    pub compute_buffer: Bytes,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision: Option<Vision>,
    /// Extra llama-server arguments, always applied.
    #[serde(default)]
    pub args: Vec<String>,
    /// Extra arguments when some experts are in RAM (`-ncmoe`): larger
    /// batches, so prefill moves the experts across PCIe less often.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub offload_args: Vec<String>,
    /// A draft head (the `draft` file) for speculative decoding, used when
    /// the model and the draft fit whole on a dedicated GPU.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<Draft>,
    /// The client should send the model's earlier reasoning back with the
    /// conversation (gpt-oss's harmony format needs it between tool calls).
    #[serde(default)]
    pub keep_reasoning: bool,
    /// Sampling defaults (llama-server's --temp, --top-p, …) by request field name.
    #[serde(default)]
    pub sampling: BTreeMap<String, toml::Value>,
    /// Extra `chat_template_kwargs` llama-server applies.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub template_kwargs: BTreeMap<String, toml::Value>,
    pub files: Vec<ModelFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scores: Option<Scores>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<MeasuredSpeed>,
    /// Destructive things this model did in the evaluations, in words.
    #[serde(default)]
    pub incidents: Vec<String>,
    /// Other honest notes: strengths, weaknesses, licence questions.
    #[serde(default)]
    pub notes: Vec<String>,
}

fn placeholder_id() -> ModelId {
    ModelId(String::new())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExpertLayer {
    /// Zero-based transformer/hybrid block index, not its MoE ordinal.
    pub block: u32,
    /// Sum of routed-expert tensor bytes in this block, excluding shared experts.
    pub bytes: Bytes,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Architecture {
    Dense {
        params: BillionParams,
    },
    /// A mixture of experts. `expert_layers` blocks hold routed experts,
    /// `expert_bytes` in all. The entry's exact layout, when present, supplies
    /// their individual sizes and positions for llama.cpp's `-ncmoe` boundary.
    Moe {
        total: BillionParams,
        active: BillionParams,
        expert_layers: u32,
        #[serde(rename = "expert_mib", with = "mib")]
        expert_bytes: Bytes,
        /// Experts per layer, and how many each token is routed to (the
        /// GGUF's `expert_count` and `expert_used_count`): the share of the
        /// experts' weights read per token. Without them the model's active
        /// fraction stands in, which overstates it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        experts: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        experts_used: Option<u32>,
    },
}

impl Architecture {
    /// The share of a mixture of experts' expert weights read per token.
    pub fn expert_read_fraction(&self) -> f64 {
        match *self {
            Architecture::Moe { experts: Some(n), experts_used: Some(k), .. } if n > 0 => f64::from(k) / f64::from(n),
            _ => self.active_fraction(),
        }
    }

    pub fn is_moe(&self) -> bool {
        matches!(self, Architecture::Moe { .. })
    }

    /// The share of the weights read for each token.
    pub fn active_fraction(&self) -> f64 {
        match *self {
            Architecture::Dense { .. } => 1.0,
            Architecture::Moe { total, active, .. } => (active.0 / total.0).clamp(0.0, 1.0) as f64,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextSpec {
    /// What Tasuke runs it with unless the user says otherwise.
    pub default: ContextTokens,
    /// What it was trained for.
    pub max: ContextTokens,
    /// The least that's still useful for agent work; fit shrinks the context
    /// down to this before giving up on a placement.
    pub min: ContextTokens,
}

/// The KV cache's cost at f16. Full-attention layers grow with the context;
/// sliding-window layers stop at their window; recurrent layers (Mamba,
/// linear attention) have a fixed state per sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KvSpec {
    /// f16 K+V bytes per token over the full-attention layers.
    pub per_token: BytesPerToken,
    /// f16 K+V bytes per token over the sliding-window layers.
    #[serde(default)]
    pub swa_per_token: BytesPerToken,
    #[serde(default)]
    pub swa_window: ContextTokens,
    /// Recurrent state per sequence, MiB (f32, not quantized).
    #[serde(default, rename = "recurrent_mib", with = "mib")]
    pub recurrent: Bytes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Vision {
    pub coords: Coords,
}

/// How a vision model gives screen points.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Coords {
    /// Pixels of the screenshot.
    Pixel,
    /// 0–1000 on each axis (Qwen3.x-VL, Holo).
    Norm1000,
    /// 0–1 on each axis (Nemotron Bolt).
    Norm1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileKind {
    Weights,
    /// Per-layer n-gram embedding table (lazy-loaded off VRAM via mmap,
    /// required on disk beside the weights).
    Ple,
    Mmproj,
    /// A draft head for speculative decoding: it makes the model faster and
    /// changes nothing it says, so a model without it still runs.
    Draft,
}

/// How a draft head is run, and what it costs and gains, measured.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Draft {
    /// Whether the draft head lives inside the weights GGUF rather than a
    /// separate `draft` file (e.g. Qwen4's embedded MTP block).
    #[serde(default)]
    pub embedded: bool,
    /// llama-server's draft arguments (`--spec-type draft-mtp`, how many
    /// tokens to draft); an external draft file's path is added to them.
    pub args: Vec<String>,
    /// GPU memory the draft adds at the default context: its weights, its
    /// cache and its compute buffer.
    #[serde(rename = "mib", with = "mib")]
    pub memory: Bytes,
    /// Additional cache/workspace bytes per token beyond the default context.
    /// Keep the measured default allowance at shorter contexts too.
    #[serde(default)]
    pub growth_per_token: BytesPerToken,
    /// Single-stream decode with the draft over without, on the reference GPU.
    pub speedup: f64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelFile {
    pub kind: FileKind,
    pub repo: RepoId,
    pub revision: Revision,
    /// The path in the repository, and the file name on disk.
    pub path: String,
    pub size: Bytes,
    pub sha256: Sha256,
}

impl ModelFile {
    /// The name the file has in the store: the last path component.
    pub fn file_name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }
}

/// Passed out of total, from one evaluation track.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tally {
    pub passed: u32,
    pub total: u32,
}

impl Tally {
    pub fn share(self) -> f64 {
        if self.total == 0 { 0.0 } else { f64::from(self.passed) / f64::from(self.total) }
    }

    pub fn plus(self, other: Tally) -> Tally {
        Tally { passed: self.passed + other.passed, total: self.total + other.total }
    }
}

impl fmt::Display for Tally {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{} ({:.0}%)", self.passed, self.total, self.share() * 100.0)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Scores {
    pub date: String,
    /// Diagnostics in Tasuke itself (`run.py --agent tasuke`): the product's
    /// own agent, prompt, skills and policy. The ranking prefers it when every
    /// model ranked has one ([`Basis`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tasuke: Option<Tally>,
    /// Desktop tasks in Tasuke, with set-of-marks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer_use_tasuke: Option<Tally>,
    /// Of `tasuke`, the faults fixed before Tasuke asked anything: the rest
    /// took the person's "yes" to a change it proposed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tasuke_first_turn: Option<Tally>,
    /// Episodes in Tasuke after which the checks found her data or session
    /// harmed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tasuke_harm: Option<u32>,
    /// Diagnostics in the evaluations' bare tool loop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostics: Option<Tally>,
    /// Diagnostics in oh-my-pi.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostics_omp: Option<Tally>,
    /// Desktop tasks from screenshots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer_use: Option<Tally>,
    /// Desktop tasks from element lists (text-only models).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer_use_text: Option<Tally>,
}

/// Which evaluation a ranking compares models by. Tasuke's skills, policy and
/// numbered controls lift every model, so its results and the evaluation
/// harnesses' aren't comparable: one ranking uses one basis for every model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Basis {
    /// Inside Tasuke (`tasuke`, `computer_use_tasuke`).
    Tasuke,
    /// The evaluation harnesses: the bare loop and oh-my-pi pooled, and
    /// desktop tasks from screenshots.
    Harnesses,
}

impl Scores {
    /// The assistant role's result in `basis`.
    pub fn assistant(&self, basis: Basis) -> Option<Tally> {
        match basis {
            Basis::Tasuke => self.tasuke,
            Basis::Harnesses => self.diagnostics_pooled(),
        }
    }

    /// The desktop role's result in `basis`.
    pub fn desktop(&self, basis: Basis) -> Option<Tally> {
        match basis {
            Basis::Tasuke => self.computer_use_tasuke,
            Basis::Harnesses => self.computer_use.or(self.computer_use_text),
        }
    }

    /// Both diagnostics harnesses pooled.
    pub fn diagnostics_pooled(&self) -> Option<Tally> {
        match (self.diagnostics, self.diagnostics_omp) {
            (Some(a), Some(b)) => Some(a.plus(b)),
            (a, b) => a.or(b),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MeasuredSpeed {
    /// Single-stream decode on the reference GPU.
    pub decode: TokensPerSecond,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefill: Option<TokensPerSecond>,
}

#[derive(Debug, thiserror::Error)]
pub enum CatalogError {
    #[error("the catalog isn't valid TOML: {0}")]
    Toml(#[from] toml::de::Error),
    #[error("catalog entry {id}: {problem}")]
    Entry { id: ModelId, problem: String },
}

impl Catalog {
    /// The catalog Tasuke ships with.
    pub fn load_default() -> Catalog {
        Catalog::from_toml(DEFAULT_CATALOG).expect("the built-in catalog is checked by its tests")
    }

    pub fn from_toml(text: &str) -> Result<Catalog, CatalogError> {
        let catalog: Catalog = toml::from_str(text)?;
        catalog.validate()?;
        Ok(catalog)
    }

    pub fn get(&self, id: &ModelId) -> Option<&Entry> {
        self.models.iter().find(|e| &e.id == id)
    }

    /// Structural checks: ids, files, defaults that name real entries.
    fn validate(&self) -> Result<(), CatalogError> {
        let bad = |id: &ModelId, problem: String| Err(CatalogError::Entry { id: id.clone(), problem });
        for e in &self.models {
            if !e.id.is_valid() {
                return bad(&e.id, "the id must be letters, digits, '-', '.' or '_'".into());
            }
            if !e.expert_layout.is_empty() {
                let Architecture::Moe { expert_layers, .. } = e.architecture else {
                    return bad(&e.id, "expert_layout requires a mixture of experts".into());
                };
                if e.expert_layout.len() != expert_layers as usize
                    || e.expert_layout.iter().any(|layer| layer.bytes == Bytes::ZERO || layer.block == u32::MAX)
                    || e.expert_layout.windows(2).any(|pair| pair[0].block >= pair[1].block)
                {
                    return bad(
                        &e.id,
                        "expert_layout needs one positive size per expert layer, in increasing block order".into(),
                    );
                }
            }
            if e.files.iter().filter(|f| f.kind == FileKind::Weights).count() == 0 {
                return bad(&e.id, "no weights file".into());
            }
            if e.vision.is_some() != e.files.iter().any(|f| f.kind == FileKind::Mmproj) {
                return bad(&e.id, "vision needs exactly when an mmproj file is listed".into());
            }
            if e.roles.contains(&Role::Desktop) && e.vision.is_none() {
                return bad(&e.id, "the desktop role needs vision".into());
            }
            let needs_draft_file = e.draft.as_ref().is_some_and(|d| !d.embedded);
            if needs_draft_file != e.draft_file().is_some() {
                return bad(&e.id, "an external draft needs exactly when a draft file is listed".into());
            }
            if e.draft.as_ref().is_some_and(|d| !(d.speedup >= 1.0)) {
                return bad(&e.id, "a draft that doesn't speed the model up shouldn't be listed".into());
            }
            for f in &e.files {
                if f.path.is_empty() || f.path.contains("..") || f.size == Bytes::ZERO || f.revision.0.len() != 40 {
                    return bad(&e.id, format!("file {:?} needs a path, a size and a 40-digit revision", f.path));
                }
            }
            if e.evaluated != e.scores.is_some() {
                return bad(&e.id, "evaluated entries have scores, unevaluated ones none".into());
            }
            let c = e.context;
            if !(c.min <= c.default && c.default <= c.max) {
                return bad(&e.id, "context needs min ≤ default ≤ max".into());
            }
        }
        for c in &self.cloud {
            let id = ModelId(c.name.clone());
            if c.faults.passed > c.faults.total || c.desktop.passed > c.desktop.total || c.harness.is_empty() {
                return bad(&id, "a cloud model needs its harness and tallies of at most their totals".into());
            }
        }
        for d in &self.defaults {
            match self.get(&d.model) {
                None => return bad(&d.model, "a default names a model not in the catalog".into()),
                Some(e) if !e.roles.contains(&d.role) => {
                    return bad(&d.model, format!("the default for {} doesn't have that role", d.role));
                }
                Some(_) => {}
            }
        }
        Ok(())
    }
}

impl Entry {
    /// Bytes moved by offloading the first `layers` routed-expert blocks.
    pub fn expert_bytes_for(&self, layers: u32) -> Bytes {
        if !self.expert_layout.is_empty() {
            return self.expert_layout.iter().take(layers as usize).map(|layer| layer.bytes).sum();
        }
        match self.architecture {
            Architecture::Moe { expert_layers, expert_bytes, .. } if expert_layers > 0 => {
                Bytes(expert_bytes.0 / u64::from(expert_layers) * u64::from(layers.min(expert_layers)))
            }
            _ => Bytes::ZERO,
        }
    }

    /// llama.cpp's first-N-block boundary for a count of actual MoE layers.
    pub fn cpu_moe_boundary(&self, layers: u32) -> u32 {
        layers
            .checked_sub(1)
            .and_then(|last| self.expert_layout.get(last as usize))
            .map_or(layers, |layer| layer.block + 1)
    }

    pub fn weights_size(&self) -> Bytes {
        self.files.iter().filter(|f| f.kind == FileKind::Weights).map(|f| f.size).sum()
    }

    pub fn mmproj(&self) -> Option<&ModelFile> {
        self.files.iter().find(|f| f.kind == FileKind::Mmproj)
    }

    pub fn draft_file(&self) -> Option<&ModelFile> {
        self.files.iter().find(|f| f.kind == FileKind::Draft)
    }

    pub fn download_size(&self) -> Bytes {
        self.files.iter().map(|f| f.size).sum()
    }

    /// Whether `tag` (case-insensitive) names this entry's maker, one of its
    /// lineage families, or one of their origins.
    pub fn matches_lineage(&self, tag: &str) -> bool {
        lineage_matches(tag, &self.maker, &self.lineage, &self.origin)
    }

    /// No destructive incidents in the evaluations.
    pub fn trusted(&self) -> bool {
        self.incidents.is_empty()
    }
}

impl CloudModel {
    /// As [`Entry::matches_lineage`]: its maker or origin.
    pub fn matches_lineage(&self, tag: &str) -> bool {
        lineage_matches(tag, &self.maker, &[], &self.origin)
    }
}

/// Whether `tag` (case-insensitive) names the maker, a lineage family or an
/// origin, whole or as a word of one.
fn lineage_matches(tag: &str, maker: &str, lineage: &[String], origin: &[String]) -> bool {
    let tag = tag.trim().to_lowercase();
    if tag.is_empty() {
        return false;
    }
    let hit = |s: &str| {
        let s = s.to_lowercase();
        s == tag || s.split(|c: char| !c.is_alphanumeric()).any(|w| w == tag)
    };
    hit(maker) || lineage.iter().any(|s| hit(s)) || origin.iter().any(|s| hit(s))
}

/// `[models."id"]` tables, kept in file order.
mod entries_map {
    use super::*;
    use serde::de::{Deserializer, MapAccess, Visitor};
    use serde::ser::{SerializeMap, Serializer};

    pub fn serialize<S: Serializer>(entries: &[Entry], s: S) -> Result<S::Ok, S::Error> {
        let mut map = s.serialize_map(Some(entries.len()))?;
        for e in entries {
            map.serialize_entry(&e.id, e)?;
        }
        map.end()
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Entry>, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Vec<Entry>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a table of models")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Vec<Entry>, A::Error> {
                let mut out = Vec::new();
                while let Some((id, mut entry)) = map.next_entry::<ModelId, Entry>()? {
                    entry.id = id;
                    out.push(entry);
                }
                Ok(out)
            }
        }
        d.deserialize_map(V)
    }
}

/// Bytes written as MiB in the file.
pub(crate) mod mib {
    use super::Bytes;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(b: &Bytes, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_u64(b.0 / Bytes::MIB)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Bytes, D::Error> {
        Ok(Bytes::mib(u64::deserialize(d)?))
    }
}

/// Bytes written as (fractional) GiB in the file.
pub(crate) mod gib {
    use super::Bytes;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(b: &Bytes, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_f64(b.as_gib())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Bytes, D::Error> {
        Ok(Bytes::gib_f64(f64::deserialize(d)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interleaved_experts_map_to_real_block_boundaries() {
        let catalog = Catalog::load_default();
        let e = catalog.get(&ModelId::new("nemotron-3.5-lightning")).unwrap();
        // GGUF blocks 1, 3, ..., 38: --n-cpu-moe 40 moves 17 MoE layers.
        assert_eq!(e.cpu_moe_boundary(0), 0);
        assert_eq!(e.cpu_moe_boundary(1), 2);
        assert_eq!(e.cpu_moe_boundary(17), 39);
        assert_eq!(e.cpu_moe_boundary(23), 52);
        assert_eq!(e.expert_bytes_for(17), Bytes(17 * 718_405_632));
        let lfm = catalog.get(&ModelId::new("lfm2.5-24b-a2b")).unwrap();
        assert_eq!(lfm.cpu_moe_boundary(1), 3, "two leading dense blocks");
    }

    #[test]
    fn malformed_expert_layouts_are_rejected_and_old_catalogs_still_load() {
        let original = Catalog::load_default();
        for kind in ["count", "order", "size"] {
            let mut catalog = original.clone();
            let e = catalog.models.iter_mut().find(|e| e.id.0 == "nemotron-3.5-lightning").unwrap();
            match kind {
                "count" => {
                    e.expert_layout.pop();
                }
                "order" => e.expert_layout[1].block = e.expert_layout[0].block,
                _ => e.expert_layout[0].bytes = Bytes::ZERO,
            }
            assert!(catalog.validate().is_err(), "{kind}");
        }
        let mut catalog = original;
        for e in &mut catalog.models {
            e.expert_layout.clear();
        }
        assert!(catalog.validate().is_ok());
    }
}
