// SPDX-License-Identifier: MIT OR Apache-2.0
//! Evaluate an update and ask Nix what it would build, without changing the
//! installed configuration or building packages. A missing substitute is a
//! warning, not evidence that a package is incompatible.
use std::collections::BTreeSet;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use yukimi_config::{branch, edit, lock, sekka};

use crate::{
    nix,
    setup::{Kind, Setup},
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Request {
    pub inputs: Vec<String>,
    pub sekka: bool,
    pub follow: Option<(String, String)>,
}

/// The lock is immutable. The source identity includes the fetched tree and
/// its revision metadata; root independently verifies it and the lock changes.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Report {
    pub source: String,
    pub lock: PathBuf,
    /// The planned builds that compile, by name (`build_names`).
    pub builds: Vec<String>,
}

impl Report {
    pub fn warning(&self) -> Option<String> {
        if self.builds.is_empty() {
            return None;
        }
        let mut names = self.builds.iter().take(8).map(|name| format!("• {name}")).collect::<Vec<_>>();
        if self.builds.len() > names.len() {
            names.push(format!("…and {} more", self.builds.len() - names.len()));
        }
        Some(format!(
            "These packages need local builds for this update:\n\n{}\n\n\
             Yukimi checked the proposed configuration, but has not built these packages. \
             They may fail to build, which would stop the update. A missing download does not \
             mean a package is incompatible.\n\nContinue with the update and build them?",
            names.join("\n")
        ))
    }
}

fn command() -> Command {
    let mut c = nix::command();
    // Evaluation must not start an import-from-derivation build. Fetches
    // during snapshotting, migration and updating all report live progress.
    c.args(["--option", "allow-import-from-derivation", "false", "--log-format", "internal-json", "-v"]);
    c.env("LC_ALL", "C");
    c
}

fn output(c: Command, run: &mut impl FnMut(Command) -> Result<Output, String>) -> Result<Output, String> {
    let out = run(c)?;
    if !out.status.success() {
        let stderr = crate::log::strip_ansi(&String::from_utf8_lossy(&out.stderr));
        let mut progress = crate::log::Progress::default();
        for line in stderr.split(['\r', '\n']) {
            progress.feed(line);
        }
        return Err(nix::last_error(progress.errors().last().unwrap_or(&stderr)));
    }
    Ok(out)
}

#[derive(Deserialize, Serialize)]
struct Snapshot {
    root: PathBuf,
    flake: PathBuf,
    info: serde_json::Value,
}

fn snapshot(flake: &Path, run: &mut impl FnMut(Command) -> Result<Output, String>) -> Result<(Snapshot, bool), String> {
    // Resolve the CLI installable first: getFlake on a bare absolute path
    // uses the path fetcher, even when the updater sees a Git worktree.
    let mut c = command();
    c.args(["flake", "metadata", "--json", "--no-update-lock-file"]).arg(flake);
    let metadata: serde_json::Value = serde_json::from_slice(&output(c, run)?.stdout).map_err(|e| e.to_string())?;
    let url = metadata["resolvedUrl"].as_str().ok_or("Nix did not resolve the configuration")?;
    let git = metadata["resolved"]["type"] == "git";
    let expression = format!(
        "let f = builtins.getFlake {}; in {{ root = f.sourceInfo.outPath; flake = f.outPath; \
         info = builtins.removeAttrs f.sourceInfo [ \"outPath\" ]; }}",
        edit::nix_string(url)
    );
    let mut c = command();
    c.args(["eval", "--json", "--impure", "--no-update-lock-file", "--expr", &expression]);
    let snapshot: Snapshot = serde_json::from_slice(&output(c, run)?.stdout).map_err(|e| e.to_string())?;
    if !snapshot.root.starts_with("/nix/store")
        || !snapshot.root.is_dir()
        || !snapshot.flake.starts_with(&snapshot.root)
    {
        return Err("Nix did not return a configuration snapshot".into());
    }
    Ok((snapshot, git))
}

fn git_command() -> Command {
    let mut c = Command::new("git");
    // The root validator may read a configuration owned by the caller. No
    // hooks, checkout or original index writes are needed for the private copy.
    c.args(["-c", "safe.directory=*", "-c", "core.hooksPath=/dev/null"]);
    for key in [
        "GIT_DIR",
        "GIT_COMMON_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_CONFIG_COUNT",
        "GIT_CONFIG_PARAMETERS",
    ] {
        c.env_remove(key);
    }
    c.env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_TERMINAL_PROMPT", "0");
    c
}

/// The same authorized flake transformation used by the updater.
pub fn prepare_flake(text: &str, request: &Request) -> Result<String, String> {
    let mut text = if request.sekka { sekka::prepare(text)? } else { text.to_owned() };
    if let Some((input, followed)) = &request.follow {
        let path = ["inputs", input.as_str(), "url"];
        let url = edit::string_value(&text, &path)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("flake.nix doesn't give {input}'s address as inputs.{input}.url"))?;
        let url =
            branch::for_input(input, &url, followed).ok_or_else(|| format!("{input} cannot follow {followed}"))?;
        text = edit::set_string_value(&text, &path, &url).map_err(|e| e.to_string())?;
    }
    Ok(text)
}

/// A private, disposable copy of the source Nix actually sees (including
/// Git's tracked-file selection). It is never used as root's build source.
pub struct Candidate {
    root: PathBuf,
    pub dir: PathBuf,
    pub source: String,
    pub inputs: Vec<String>,
}

impl Drop for Candidate {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Candidate {
    /// For checking an update: Nix locks whatever address the request changes.
    pub fn prepare(
        setup: &Setup,
        request: &Request,
        run: &mut impl FnMut(Command) -> Result<Output, String>,
    ) -> Result<Self, String> {
        Self::prepared(setup, request, None, run)
    }

    /// For judging the lock a check proposed (`checked`), as root does before
    /// accepting it. The updated inputs start from the checked lock's entries
    /// (`lock::with_checked_sources`), and Nix still decides: it keeps an
    /// entry that is for the address this copy's flake names, and locks the
    /// input itself when it is for another. So root fetches nothing the check
    /// already resolved, in a Git cache of its own that has no clone yet,
    /// and a checked lock from another address is refused as before.
    pub fn prepare_to_judge(
        setup: &Setup,
        request: &Request,
        checked: &str,
        run: &mut impl FnMut(Command) -> Result<Output, String>,
    ) -> Result<Self, String> {
        Self::prepared(setup, request, Some(checked), run)
    }

    fn prepared(
        setup: &Setup,
        request: &Request,
        checked: Option<&str>,
        run: &mut impl FnMut(Command) -> Result<Output, String>,
    ) -> Result<Self, String> {
        if setup.kind != Kind::Flake {
            return Err("Compatibility checks need a flake configuration".into());
        }
        let (snapshot, git) = snapshot(&setup.dir, run)?;
        let source = serde_json::to_string(&snapshot).map_err(|e| e.to_string())?;
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "yukimi-preflight-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::DirBuilder::new().mode(0o700).create(&root).map_err(|e| e.to_string())?;
        let dir = root.join(snapshot.flake.strip_prefix(&snapshot.root).map_err(|e| e.to_string())?);
        let mut candidate = Self { root, dir, source, inputs: request.inputs.clone() };
        if git {
            let mut c = git_command();
            c.arg("-C").arg(&setup.dir).args(["rev-parse", "--show-toplevel"]);
            let original = String::from_utf8(output(c, run)?.stdout).map_err(|e| e.to_string())?;
            let mut c = git_command();
            // Borrow objects read-only, but keep an independent HEAD, index,
            // configuration and refs. This also supports linked worktrees and
            // shallow clones without copying an unbounded repository history.
            c.args(["clone", "--shared", "--no-checkout", "--template=", "--"])
                .arg(original.trim_end_matches('\n'))
                .arg(&candidate.root);
            output(c, run)?;
            if let Some(revision) = snapshot.info["rev"].as_str().or_else(|| snapshot.info["dirtyRev"].as_str()) {
                let revision = revision.strip_suffix("-dirty").unwrap_or(revision);
                if ![40, 64].contains(&revision.len()) || !revision.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err("Nix returned an invalid Git revision".into());
                }
                let mut c = git_command();
                c.arg("-C").arg(&candidate.root).args(["reset", "--mixed", revision, "--"]);
                output(c, run)?;
            }
        }
        copy(&snapshot.root, &candidate.root, &mut 0, &mut 0).map_err(|e| e.to_string())?;
        if git {
            // Include additions already selected by Nix, even when ignored by
            // .gitignore, and retain unstaged edits/deletions from the snapshot.
            let mut c = git_command();
            c.arg("-C").arg(&candidate.root).args(["add", "--intent-to-add", "--force", "--all", "--", "."]);
            output(c, run)?;
            let (copied, _) = self::snapshot(&candidate.dir, run)?;
            if serde_json::to_string(&copied).map_err(|e| e.to_string())? != candidate.source {
                return Err("The Git configuration changed while preparing the compatibility check; check again".into());
            }
        }
        // Never write through a copied symlink back into the real
        // configuration or another location outside this private directory.
        for name in ["flake.nix", "flake.lock"] {
            if !std::fs::symlink_metadata(candidate.dir.join(name)).map_err(|e| e.to_string())?.is_file() {
                return Err(format!("Cannot check an update with a linked {name}"));
            }
        }
        let file = candidate.dir.join("flake.nix");
        let text = prepare_flake(&std::fs::read_to_string(&file).map_err(|e| e.to_string())?, request)?;
        std::fs::write(file, &text).map_err(|e| e.to_string())?;
        if request.sekka {
            let following = sekka::following(&text);
            candidate.inputs.retain(|input| !following.contains(&input.as_str()));
            if !candidate.inputs.iter().any(|input| input == "sekka") {
                candidate.inputs.push("sekka".into());
            }
        }
        if let Some((input, _)) = &request.follow
            && !candidate.inputs.contains(input)
        {
            candidate.inputs.push(input.clone());
        }
        if candidate.inputs.is_empty() {
            return Err("No update inputs were selected".into());
        }
        if let Some(checked) = checked {
            let file = candidate.dir.join("flake.lock");
            let ours = std::fs::read_to_string(&file).map_err(|e| e.to_string())?;
            if let Some(ours) = lock::with_checked_sources(&ours, checked, &candidate.inputs) {
                std::fs::write(file, ours).map_err(|e| e.to_string())?;
            }
        }
        // Normalize migration/branch changes without refreshing unrelated
        // inputs. Root repeats this independently before accepting a lock.
        let mut c = command();
        c.args(["flake", "lock"]).arg(&candidate.dir);
        output(c, run)?;
        Ok(candidate)
    }
}

fn copy(from: &Path, to: &Path, count: &mut usize, bytes: &mut u64) -> std::io::Result<()> {
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        *count += 1;
        let kind = entry.file_type()?;
        let target = to.join(entry.file_name());
        if *count > 20_000 {
            return Err(std::io::Error::other("Configuration has too many files to check"));
        }
        if kind.is_dir() {
            std::fs::DirBuilder::new().mode(0o700).create(&target)?;
            copy(&entry.path(), &target, count, bytes)?;
        } else if kind.is_file() {
            *bytes += entry.metadata()?.len();
            if *bytes > 128 * 1024 * 1024 {
                return Err(std::io::Error::other("Configuration is too large to check"));
            }
            std::fs::copy(entry.path(), &target)?;
            let executable = entry.metadata()?.permissions().mode() & 0o111 != 0;
            std::fs::set_permissions(target, std::fs::Permissions::from_mode(if executable { 0o700 } else { 0o600 }))?;
        } else if kind.is_symlink() {
            std::os::unix::fs::symlink(std::fs::read_link(entry.path())?, target)?;
        } else {
            return Err(std::io::Error::other("Configuration contains a special file"));
        }
    }
    Ok(())
}

/// Nix's JSON build result lists requested outputs, not the complete build
/// plan. Read only its explicit dry-run build section, never warning paths
/// or cached downloads. Refuse malformed paths in the build section.
pub fn planned_builds(stderr: &str) -> Result<Vec<String>, String> {
    let mut builds = BTreeSet::new();
    let mut in_builds = false;
    for line in crate::log::strip_ansi(stderr).lines() {
        let line = line.trim();
        if line.ends_with("will be built:") {
            in_builds = true;
        } else if in_builds && line.starts_with("/nix/store/") && line.ends_with(".drv") {
            builds.insert(line.to_owned());
        } else if !line.is_empty() {
            if in_builds && line.starts_with("/nix/store/") {
                return Err("Nix's proposed build list could not be read".into());
            }
            in_builds = false;
        }
    }
    Ok(builds.into_iter().collect())
}

/// What building a derivation on this computer amounts to. The nightly's
/// coverage gate sorts what a fresh system would build the same way (`kind`
/// in `scripts/check_cache_coverage.py`), and moves `nightly` only when none
/// of it compiles. `data/build-kinds.json` holds the two to one rule: both
/// run its cases.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BuildKind {
    /// Meant to be built where it is used (`preferLocalBuild`, or
    /// `allowSubstitutes` off), such as a configuration file.
    Local,
    /// A fixed-output derivation, which fetches its source.
    Download,
    /// Put together without a C compiler (`stdenvNoCC`) or any other compiler
    /// or build tool among its inputs: an initrd, Determinate Nixd from its
    /// download.
    Copy,
    /// Everything else.
    Compile,
}

/// Inputs that mean a derivation compiles, by name without the hash. Nixpkgs
/// builds .NET projects with `stdenvNoCC`, so its SDK is named here: wrapped
/// or not, and several combined into one. Its runtime alone, which runs a
/// program built elsewhere, is not. Bun, Mono, Dart, Flutter, Swift, Deno,
/// Gradle, Maven, Mill and sbt are wanted only to build something, so they
/// are named too, before a builder of theirs moves to `stdenvNoCC`.
///
/// Decided on purpose: a derivation put together with `stdenvNoCC` whose
/// toolchain isn't named here counts as a copy, and Yukimi doesn't name it.
/// A toolchain found missing is added here and to the coverage gate's list
/// (`scripts/check_cache_coverage.py`), with a case in
/// `data/build-kinds.json`.
const COMPILERS: [&str; 27] = [
    "rustc-",
    "cargo-",
    "go-",
    "gcc-",
    "clang-",
    "llvm-",
    "cmake-",
    "meson-",
    "ninja-",
    "ghc-",
    "zig-",
    "openjdk-",
    "jdk-",
    "nodejs-",
    "bun-",
    "dotnet-sdk-",
    "dotnet-wrapped-combined",
    "mono-",
    "dart-",
    "flutter-",
    "swift-",
    "deno-",
    "gradle-",
    "maven-",
    "mill-",
    "sbt-",
    "stdenv-linux.drv",
];

/// The outputs that hold a compiler's runtime libraries and not the compiler.
/// GCC keeps libstdc++ in `lib` and libgcc_s in `libgcc`, and a program built
/// elsewhere is packaged beside them: Chrome from its maker's download, the
/// runtime root Steam runs in. Decided on purpose: an input wanted for these
/// alone compiles nothing, so it does not make its derivation a compile.
const RUNTIME_LIBRARIES: [&str; 2] = ["lib", "libgcc"];

/// A derivation's settings, wherever its format keeps them. Current Nix
/// prints a derivation's structured attributes beside `env`, as
/// `structuredAttrs`, where older Nix put them inside it as `__json`. Nixpkgs
/// now builds most derivations that way, and their `env` then holds only the
/// output paths: read from `env` alone, every generated configuration file
/// would be named as a package to build.
struct Settings<'a> {
    env: &'a serde_json::Map<String, serde_json::Value>,
    json: serde_json::Value,
    attributes: Option<&'a serde_json::Value>,
}

impl<'a> Settings<'a> {
    fn of(info: &'a serde_json::Value) -> Result<Self, String> {
        let env = info["env"].as_object().ok_or("Nix's derivation settings could not be read")?;
        let json = env
            .get("__json")
            .and_then(|s| s.as_str())
            .map(serde_json::from_str)
            .transpose()
            .map_err(|e| format!("Invalid derivation settings: {e}"))?
            .unwrap_or(serde_json::Value::Null);
        Ok(Self { env, json, attributes: info.get("structuredAttrs").filter(|attributes| attributes.is_object()) })
    }

    fn get(&self, name: &str) -> Option<&serde_json::Value> {
        self.attributes.and_then(|a| a.get(name)).or_else(|| self.json.get(name)).or_else(|| self.env.get(name))
    }
}

/// One of the derivations another is built from.
struct Input<'a> {
    /// Its name, without the hash.
    name: &'a str,
    /// The outputs of it that are wanted, as Nix names them.
    outputs: &'a [serde_json::Value],
}

/// Whether `name` (without its store hash) names a compiler or build tool:
/// either a direct entry in [`COMPILERS`] (requiring a versioned `bun-<digit>`
/// executable so binary `.zip` archives and `bun-pkg-*` caches are not counted)
/// or a cross-target GCC/Clang derivation (`<target>-gcc-wrapper-*`,
/// `<target>-gcc-<digit>*`, `<target>-clang-wrapper-*`, `<target>-clang-<digit>*`).
fn is_compiler_name(name: &str) -> bool {
    if let Some(rest) = name.strip_prefix("bun-") {
        return rest.as_bytes().first().is_some_and(u8::is_ascii_digit);
    }
    if COMPILERS.iter().any(|compiler| *compiler != "bun-" && name.starts_with(compiler)) {
        return true;
    }
    ["-gcc-", "-clang-"].iter().any(|needle| {
        name.split_once(needle).is_some_and(|(_, rest)| {
            rest.starts_with("wrapper-") || rest.as_bytes().first().is_some_and(u8::is_ascii_digit)
        })
    })
}

impl Input<'_> {
    /// Whether this is a compiler or build tool, wanted for more than its
    /// runtime libraries. An input that names no outputs says nothing about
    /// what is wanted of it, so it counts.
    fn is_compiler(&self) -> bool {
        let libraries_alone = !self.outputs.is_empty()
            && self
                .outputs
                .iter()
                .all(|output| output.as_str().is_some_and(|output| RUNTIME_LIBRARIES.contains(&output)));
        is_compiler_name(self.name) && !libraries_alone
    }
}

/// The derivations this one is built from. Current Nix lists them under
/// `inputs.drvs`, older Nix under `inputDrvs`, as store paths or as their
/// names in the store, each with the outputs wanted: under `outputs`, or as
/// the list itself.
fn inputs(info: &serde_json::Value) -> impl Iterator<Item = Input<'_>> {
    info.pointer("/inputs/drvs")
        .or_else(|| info.get("inputDrvs"))
        .and_then(|drvs| drvs.as_object())
        .into_iter()
        .flatten()
        .filter_map(|(path, wanted)| {
            let name = path.rsplit('/').next()?.get(33..)?;
            let outputs = wanted.get("outputs").unwrap_or(wanted).as_array().map_or(&[][..], Vec::as_slice);
            Some(Input { name, outputs })
        })
}

fn kind(info: &serde_json::Value, settings: &Settings<'_>) -> Result<BuildKind, String> {
    let fixed = info["outputs"]
        .as_object()
        .ok_or("Nix's derivation outputs could not be read")?
        .values()
        .any(|out| out.get("hash").is_some());
    if fixed {
        return Ok(BuildKind::Download);
    }
    // Nix writes a setting as text in `env` ("1" and "") and as itself among
    // structured attributes.
    let local = settings.get("preferLocalBuild").is_some_and(|v| v == "1" || v == true || v == 1);
    let no_substitutes = settings.get("allowSubstitutes").is_some_and(|v| v == "" || v == "0" || v == false || v == 0);
    if local || no_substitutes {
        return Ok(BuildKind::Local);
    }
    // A derivation that names no inputs at all says nothing about how it is
    // built, so it counts as compiling.
    let without_compiler = inputs(info).any(|input| input.name.starts_with("stdenv-linux-no-cc"))
        && !inputs(info).any(|input| input.is_compiler());
    Ok(if without_compiler { BuildKind::Copy } else { BuildKind::Compile })
}

/// The planned builds worth asking about: those that compile. Generated
/// configuration, fixed-output downloads and what is put together without a
/// compiler are expected on every update (a new kernel's initrd) and finish
/// quickly. This does not attempt to predict compiler errors, and it still
/// names what compiles nothing but looks as if it might: a package that
/// unpacks its maker's download with Nixpkgs' full `stdenv`.
pub fn build_names(value: &serde_json::Value) -> Result<Vec<String>, String> {
    let derivations =
        value.get("derivations").unwrap_or(value).as_object().ok_or("Nix's derivations could not be read")?;
    let mut names = BTreeSet::new();
    for (path, info) in derivations {
        let settings = Settings::of(info)?;
        if kind(info, &settings)? != BuildKind::Compile {
            continue;
        }
        let name = settings
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::to_owned)
            .or_else(|| path.rsplit('/').next()?.get(33..)?.strip_suffix(".drv").map(str::to_owned))
            .ok_or("Nix's package name could not be read")?;
        names.insert(name);
    }
    Ok(names.into_iter().collect())
}

pub fn check(
    setup: &Setup,
    request: &Request,
    run: &mut impl FnMut(Command) -> Result<Output, String>,
) -> Result<Report, String> {
    let candidate = Candidate::prepare(setup, request, run)?;
    let mut c = command();
    c.args(["flake", "update", "--refresh", "--flake"]).arg(&candidate.dir).args(&candidate.inputs);
    output(c, run)?;
    // Match the updater: a flake with exactly one system may use a name
    // different from the machine's hostname.
    let mut c = command();
    c.args(["eval", "--json", "--no-update-lock-file", "--apply", "builtins.attrNames"])
        .arg(format!("{}#nixosConfigurations", candidate.dir.display()));
    let names: Vec<String> = serde_json::from_slice(&output(c, run)?.stdout).map_err(|e| e.to_string())?;
    let host = if names.contains(&setup.host) {
        &setup.host
    } else if names.len() == 1 {
        &names[0]
    } else {
        return Err(format!("The flake has no configuration named {:?} (it has {})", setup.host, names.join(", ")));
    };
    let host = edit::nix_string(host);
    let mut c = command();
    // The build plan is a plain diagnostic, not the requested-output JSON.
    // Keep its C-locale headings for planned_builds, at normal verbosity.
    c.args(["build", "--log-format", "raw", "--quiet", "--dry-run", "--json", "--no-link", "--no-update-lock-file"])
        .arg(format!("{}#nixosConfigurations.{host}.config.system.build.toplevel", candidate.dir.display()));
    let out = output(c, run)?;
    // Malformed/empty stdout must never look like a completed check.
    let result: serde_json::Value = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
    if !result.as_array().is_some_and(|a| a.len() == 1 && a[0]["drvPath"].as_str().is_some()) {
        return Err("Nix did not return a proposed system".into());
    }
    let drvs = planned_builds(&String::from_utf8_lossy(&out.stderr))?;
    let downloads = String::from_utf8_lossy(&out.stderr).contains("will be fetched");
    let present = result[0]["outputs"].as_object().is_some_and(|outputs| {
        !outputs.is_empty() && outputs.values().all(|path| path.as_str().is_some_and(|path| Path::new(path).exists()))
    });
    if drvs.is_empty() && !downloads && !present {
        return Err("Nix did not report whether the proposed system needs building".into());
    }
    let mut builds = Vec::new();
    for batch in drvs.chunks(100) {
        let mut c = command();
        c.args(["derivation", "show"]).args(batch);
        let out = output(c, run)?;
        builds.extend(build_names(&serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?)?);
    }
    builds.sort();
    builds.dedup();
    keep_sources(&candidate.dir.join("flake.lock"), &candidate.inputs, run)?;
    let mut c = command();
    c.args(["store", "add-path"]).arg(candidate.dir.join("flake.lock"));
    let lock = String::from_utf8(output(c, run)?.stdout).map_err(|e| e.to_string())?;
    let lock = PathBuf::from(lock.trim());
    if !lock.starts_with("/nix/store") || !lock.is_file() {
        return Err("Nix did not keep the checked lock".into());
    }
    Ok(Report { source: candidate.source.clone(), lock, builds })
}

/// Leave the source of each updated input in the store, where root's build
/// finds it. Nix doesn't always: with lazy trees, and in nixpkgs' Nix, what
/// this account fetched stays in its own cache, and root would download the
/// same commit again to build from it. An input that can't be kept is left
/// for root to fetch, as before. Only a stop, or Nix not starting, ends the
/// check.
fn keep_sources(
    lock: &Path,
    inputs: &[String],
    run: &mut impl FnMut(Command) -> Result<Output, String>,
) -> Result<(), String> {
    let lock = std::fs::read_to_string(lock).map_err(|e| e.to_string())?;
    for locked in lock::fetched_sources(&lock, inputs) {
        // Nix names the locked address itself, whatever kind of source it is.
        let mut c = command();
        c.args(["eval", "--raw", "--expr"])
            .arg(format!("builtins.flakeRefToString (builtins.fromJSON {})", edit::nix_string(&locked.to_string())));
        let named = run(c)?;
        let address = String::from_utf8_lossy(&named.stdout);
        if !named.status.success() || address.trim().is_empty() {
            continue;
        }
        let mut c = command();
        c.args(["flake", "prefetch", "--json"]).arg(address.trim());
        run(c)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn failed_fetch_reports_decoded_diagnostic_without_progress_json() {
        use std::os::unix::process::ExitStatusExt;
        let diagnostic = "error: could not fetch the input\n  remote branch is missing";
        let stderr = format!(
            "@nix {}\n@nix {}\n@nix {}\n",
            json!({"action": "start", "id": 9, "type": 112, "text": "fetching Git repository"}),
            json!({"action": "msg", "level": 0, "msg": diagnostic}),
            json!({"action": "stop", "id": 9}),
        );
        let error = output(command(), &mut |_| {
            Ok(Output {
                status: std::process::ExitStatus::from_raw(1 << 8),
                stdout: vec![],
                stderr: stderr.as_bytes().to_vec(),
            })
        })
        .unwrap_err();
        assert_eq!(error, diagnostic);
    }

    #[test]
    fn updated_sources_are_named_by_nix_and_kept_in_the_store() {
        use std::os::unix::process::ExitStatusExt;
        let dir = std::env::temp_dir().join(format!("yukimi-keep-sources-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let lock = dir.join("flake.lock");
        let sekka = json!({
            "type": "git", "url": "https://github.com/bitemyapp/sekka", "ref": "nightly", "shallow": true,
            "rev": "2111c84ac0b4555518b9482ec436f813d26905ef", "narHash": "sha256-x", "lastModified": 1,
        });
        let text = json!({ "root": "root", "version": 7, "nodes": {
            "root": { "inputs": { "sekka": "sekka", "nixpkgs": ["sekka", "nixpkgs"], "local": "local" } },
            "sekka": { "locked": sekka, "original": {} },
            "local": { "locked": { "type": "path", "path": "./local" }, "original": {} },
        }});
        std::fs::write(&lock, text.to_string()).unwrap();
        let inputs: Vec<String> = ["sekka", "nixpkgs", "local"].map(String::from).into();
        let address = "git+https://github.com/bitemyapp/sekka?ref=nightly&rev=2111c84&shallow=1";
        let answer = |code: i32, stdout: &str| -> Result<Output, String> {
            Ok(Output { status: std::process::ExitStatus::from_raw(code << 8), stdout: stdout.into(), stderr: vec![] })
        };
        let arguments =
            |c: &Command| c.get_args().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>().join(" ");

        // Only Sekka has a source to keep: Nix names it, then fetches it.
        let mut ran = Vec::new();
        keep_sources(&lock, &inputs, &mut |c| {
            ran.push(arguments(&c));
            answer(0, if ran.len() == 1 { address } else { "{}" })
        })
        .unwrap();
        let [named, kept] = ran.as_slice() else { panic!("{ran:?}") };
        assert!(named.contains("eval --raw --expr builtins.flakeRefToString (builtins.fromJSON \""), "{named}");
        assert!(named.contains(r#"\"rev\":\"2111c84ac0b4555518b9482ec436f813d26905ef\""#), "{named}");
        assert!(kept.ends_with(&format!("flake prefetch --json {address}")), "{kept}");

        // A source Nix can't name or keep is left for root to fetch.
        let mut ran = 0;
        keep_sources(&lock, &inputs, &mut |_| {
            ran += 1;
            answer(1, "")
        })
        .unwrap();
        assert_eq!(ran, 1, "nothing to fetch without an address");
        keep_sources(&lock, &inputs, &mut |c| answer(i32::from(arguments(&c).contains("prefetch")), address)).unwrap();
        // Stopping the check still stops it.
        assert_eq!(keep_sources(&lock, &inputs, &mut |_| Err("Stopped".into())), Err("Stopped".into()));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn dry_run_separates_builds_from_downloads_and_warning_paths() {
        let cargo = "/nix/store/0123456789abcdfghijklmnpqrsvwxyzab-cargo-geiger.drv";
        let output = format!(
            "warning: unrelated /nix/store/example.drv\nthese 2 derivations will be built:\n  {cargo}\n  {cargo}\nthese 2 paths will be fetched (1 MiB download):\n  /nix/store/download\n"
        );
        assert_eq!(planned_builds(&output).unwrap(), [cargo]);
        assert!(planned_builds("this derivation will be built:\n /nix/store/invalid\n").is_err());
    }

    #[test]
    fn warns_about_uncached_packages_not_configuration_or_source_downloads() {
        let drvs = json!({"derivations": {
            "cargo.drv": {"env": {"name": "cargo-geiger-0.13.0"}, "outputs": {"out": {"path":"out"}}},
            "config.drv": {"env": {"name": "etc", "preferLocalBuild":"1"}, "outputs": {"out":{}}},
            "download.drv": {"env": {"name":"source"}, "outputs": {"out":{"hash":"sha256-x"}}},
            "structured.drv": {"env": {"__json":"{\"name\":\"system-path\",\"preferLocalBuild\":true}"}, "outputs":{"out":{}}}
        }});
        assert_eq!(build_names(&drvs).unwrap(), ["cargo-geiger-0.13.0"]);
        assert!(build_names(&json!({"broken.drv": {}})).is_err());
    }

    /// What `nix build --dry-run` printed with the options `command` passes,
    /// on Determinate Nix 3.24.1 (Nix 2.35.3): copied from real runs, the
    /// list of 52 cut to its first three.
    #[test]
    fn reads_the_dry_runs_current_nix_prints() {
        let warnings = "warning: ignoring untrusted flake configuration setting 'extra-substituters'.\n\
             Pass '--accept-flake-config' to trust it\n\
             warning: Nix search path entry '/nix/var/nix/profiles/per-user/root/channels' does not exist, ignoring\n";
        let package = "/nix/store/x9myq8cg204yhv3qaaiw7x0i45xzlsnn-cowsay-pr368-probe-3.8.4.drv";
        let one = format!(
            "{warnings}this derivation will be built:\n  {package}\n\
             this path will be fetched (34.3 KiB download, 133.6 KiB unpacked):\n  \
             /nix/store/y0gicmliwz659c2xcpv0q6cg81f32ygv-source\n"
        );
        assert_eq!(planned_builds(&one).unwrap(), [package]);
        let several = format!(
            "{warnings}these 52 derivations will be built:\n  \
             /nix/store/9hhkjm7s3rhlnrqjc9lbbx027gkx5b7n-aizome-source.drv\n  \
             /nix/store/kyv672gflxgs7nwabxga85dlqwkrr4h2-aizome-0.1.0.drv\n  \
             /nix/store/1jwr5a33cwswq1s4jbxrn02yr3r4ix7x-unit-aizome-power-meter.service.drv\n"
        );
        assert_eq!(
            planned_builds(&several).unwrap(),
            [
                "/nix/store/1jwr5a33cwswq1s4jbxrn02yr3r4ix7x-unit-aizome-power-meter.service.drv",
                "/nix/store/9hhkjm7s3rhlnrqjc9lbbx027gkx5b7n-aizome-source.drv",
                "/nix/store/kyv672gflxgs7nwabxga85dlqwkrr4h2-aizome-0.1.0.drv",
            ]
        );
        // Only downloads, and nothing to do at all: no builds.
        let fetched = format!(
            "{warnings}these 2 paths will be fetched (16.1 KiB download, 51.2 KiB unpacked):\n  \
             /nix/store/2yyf4zwwag7l9bm8hx41vc9rdm2zjg1b-cowsay-3.8.4\n  \
             /nix/store/zwql6b6lrjsgsxdinsgl8r6mn2nv5aap-cowsay-3.8.4-man\n"
        );
        assert!(planned_builds(&fetched).unwrap().is_empty());
        assert!(planned_builds(warnings).unwrap().is_empty());
    }

    /// `nix derivation show` from the same Nix (its format's version 4), each
    /// derivation reduced to the fields read here. One made with structured
    /// attributes, as Nixpkgs 26.11 makes most, keeps its settings in
    /// `structuredAttrs`, and its `env` has only the output paths.
    #[test]
    fn reads_settings_where_current_nix_keeps_them() {
        let mut drvs = json!({"version": 4, "derivations": {
            // Generated configuration, with structured attributes…
            "x8rixhrqrnhhf5460i51xksribapmqgx-nixos-system-nixos-26.11.20261111.d4f25a3.drv": {
                "env": {"out": "/nix/store/x027v0ffgj5j6v1fjf6bdakxncyi4qxw-nixos-system-nixos-26.11.20261111.d4f25a3"},
                "name": "nixos-system-nixos-26.11.20261111.d4f25a3",
                "outputs": {"out": {"path": "x027v0ffgj5j6v1fjf6bdakxncyi4qxw-nixos-system-nixos-26.11.20261111.d4f25a3"}},
                "structuredAttrs": {
                    "allowSubstitutes": false,
                    "name": "nixos-system-nixos-26.11.20261111.d4f25a3",
                    "preferLocalBuild": true
                }
            },
            "2a9a5pqygqha32q70njwgskfjnzxm0jy-unit-dbus-broker.service.drv": {
                "env": {"out": "/nix/store/9mhn03gjsfgmks14kfamcb9may2235kl-unit-dbus-broker.service"},
                "name": "unit-dbus-broker.service",
                "outputs": {"out": {"path": "9mhn03gjsfgmks14kfamcb9may2235kl-unit-dbus-broker.service"}},
                "structuredAttrs": {"allowSubstitutes": false, "name": "unit-dbus-broker.service", "preferLocalBuild": true}
            },
            // …and without.
            "xhb84ya3lif5z0s6yhgq2dfi517gcs4a-etc.drv": {
                "env": {
                    "allowSubstitutes": "",
                    "name": "etc",
                    "out": "/nix/store/ih1f79x8sih79r67zi4c7yb4hlh3shrl-etc",
                    "preferLocalBuild": "1"
                },
                "name": "etc",
                "outputs": {"out": {"path": "ih1f79x8sih79r67zi4c7yb4hlh3shrl-etc"}}
            },
            // A download.
            "zk2j5xxc06y960csm5sgdwxjphqrbhcr-hello-2.12.3.tar.gz.drv": {
                "env": {"out": "/nix/store/wj7phsmi7ncidl8k00p489krqss7n9sd-hello-2.12.3.tar.gz"},
                "name": "hello-2.12.3.tar.gz",
                "outputs": {"out": {"hash": "sha256-DV9gFUOC/uELEUocNOeF2LH0kgc64tOm97FHaHs2aqA=", "method": "flat"}},
                "structuredAttrs": {"name": "hello-2.12.3.tar.gz", "preferLocalBuild": true}
            },
            // Packages, with structured attributes and without.
            "0mvzg2dqivqc8ndvy2dxsh1zx9385ysn-hello-2.12.3.drv": {
                "env": {"out": "/nix/store/sd779x86bjaqxj2lzh2jsir4h0zjz6d1-hello-2.12.3"},
                "name": "hello-2.12.3",
                "outputs": {"out": {"path": "sd779x86bjaqxj2lzh2jsir4h0zjz6d1-hello-2.12.3"}},
                "structuredAttrs": {"name": "hello-2.12.3"}
            },
            "kyv672gflxgs7nwabxga85dlqwkrr4h2-aizome-0.1.0.drv": {
                "env": {"name": "aizome-0.1.0", "out": "/nix/store/xa5hqivjn038p2pcpia1ai39cq9vpdkc-aizome-0.1.0"},
                "name": "aizome-0.1.0",
                "outputs": {"out": {"path": "xa5hqivjn038p2pcpia1ai39cq9vpdkc-aizome-0.1.0"}}
            }
        }});
        assert_eq!(build_names(&drvs).unwrap(), ["aizome-0.1.0", "hello-2.12.3"]);
        // The download is one by its output's hash, whatever else it says.
        let download = &mut drvs["derivations"]["zk2j5xxc06y960csm5sgdwxjphqrbhcr-hello-2.12.3.tar.gz.drv"];
        download["structuredAttrs"].as_object_mut().unwrap().remove("preferLocalBuild");
        assert_eq!(build_names(&drvs).unwrap(), ["aizome-0.1.0", "hello-2.12.3"]);
        // A structured derivation that names itself nowhere is named from its path.
        let hello = &mut drvs["derivations"]["0mvzg2dqivqc8ndvy2dxsh1zx9385ysn-hello-2.12.3.drv"];
        hello["structuredAttrs"].as_object_mut().unwrap().remove("name");
        assert_eq!(build_names(&drvs).unwrap(), ["aizome-0.1.0", "hello-2.12.3"]);
    }

    /// The cases the nightly's coverage gate runs too
    /// (`tests/test_cache_coverage.py`), so that Yukimi asks about an update
    /// exactly when the gate would have kept it off `nightly`.
    #[test]
    fn sorts_builds_as_the_coverage_gate_does() {
        let shared: serde_json::Value = serde_json::from_str(include_str!("../data/build-kinds.json")).unwrap();
        let cases = shared["cases"].as_array().unwrap();
        for case in cases {
            let info = &case["derivation"];
            let expected = match case["kind"].as_str().unwrap() {
                "local" => BuildKind::Local,
                "downloads" => BuildKind::Download,
                "copies" => BuildKind::Copy,
                "compiles" => BuildKind::Compile,
                other => panic!("unknown kind {other}"),
            };
            assert_eq!(kind(info, &Settings::of(info).unwrap()), Ok(expected), "{}", case["what"]);
        }
        // Every compiler known here decides a case, which the gate then has
        // to agree with: neither list grows alone.
        for compiler in COMPILERS {
            let decides = |case: &serde_json::Value| {
                case["kind"] == "compiles"
                    && inputs(&case["derivation"]).any(|input| input.name.starts_with("stdenv-linux-no-cc"))
                    && inputs(&case["derivation"]).any(|input| input.name.starts_with(compiler) && input.is_compiler())
            };
            assert!(cases.iter().any(decides), "no case for {compiler}");
        }
        // And so does every output that holds runtime libraries: a build that
        // copies only because that is all that is wanted of a compiler.
        for output in RUNTIME_LIBRARIES {
            let decides = |case: &serde_json::Value| {
                case["kind"] == "copies"
                    && inputs(&case["derivation"]).any(|input| {
                        COMPILERS.iter().any(|compiler| input.name.starts_with(compiler)) && input.outputs == [output]
                    })
            };
            assert!(cases.iter().any(decides), "no case for {output}");
        }
    }

    /// The shared cases taken from a real Sekka system's update on
    /// 2026-11-24, for which Yukimi named 17 packages to build. It no longer
    /// names that system's initrd, Determinate Nixd or the SSH server's
    /// checked configuration, nor Chrome and Steam's runtime root, which have
    /// only GCC's runtime libraries among their inputs. It still names VS
    /// Code, unpacked with Nixpkgs' full `stdenv`. The made-up cases have a
    /// hash of zeros.
    #[test]
    fn names_only_what_compiles() {
        let shared: serde_json::Value = serde_json::from_str(include_str!("../data/build-kinds.json")).unwrap();
        let made_up = |info: &serde_json::Value| {
            info["outputs"]["out"]["path"].as_str().is_some_and(|path| path.contains(&"0".repeat(32)))
        };
        let derivations: serde_json::Map<String, serde_json::Value> = shared["cases"]
            .as_array()
            .unwrap()
            .iter()
            .map(|case| &case["derivation"])
            .filter(|info| !made_up(info))
            .map(|info| (format!("{}.drv", info["name"].as_str().unwrap()), info.clone()))
            .collect();
        for name in [
            "initrd-linux-7.3.5.drv",
            "determinate-nixd-3.24.3.drv",
            "google-chrome-158.0.8127.36.drv",
            "steam-1.0.0.87-fhsenv-rootfs.drv",
        ] {
            assert!(derivations.contains_key(name), "{name}");
        }
        assert_eq!(build_names(&json!({"version": 4, "derivations": derivations})).unwrap(), ["vscode-1.147.0"]);
    }

    /// Nix before the derivation format's version 4 lists a derivation's
    /// inputs as `inputDrvs`, by store path.
    #[test]
    fn reads_inputs_where_older_nix_keeps_them() {
        let input = |name: &str| {
            let path = format!("/nix/store/00000000000000000000000000000000-{name}.drv");
            json!({ path: {"dynamicOutputs": {}, "outputs": ["out"]} })
        };
        let drvs = json!({
            "/nix/store/d7k7vlc5vcxgqfcd003y6nisf814caf7-initrd-linux-7.3.5.drv": {
                "env": {"name": "initrd-linux-7.3.5"},
                "inputDrvs": input("stdenv-linux-no-cc"),
                "outputs": {"out": {"path": "/nix/store/65hd4h647rz0wvz1x80c6zxxy7w41gcb-initrd-linux-7.3.5"}}
            },
            "/nix/store/fgfi6fq5l3gbb8s7irwhzfl5avbdq1fl-vscode-1.147.0.drv": {
                "env": {"name": "vscode-1.147.0"},
                "inputDrvs": input("stdenv-linux"),
                "outputs": {"out": {"path": "/nix/store/fh5q1rp538hi1jcncz6ryx8x9bksm8xn-vscode-1.147.0"}}
            }
        });
        assert_eq!(build_names(&drvs).unwrap(), ["vscode-1.147.0"]);
    }

    #[test]
    fn source_build_warning_does_not_claim_incompatibility() {
        let mut report = Report { source: "/nix/store/source".into(), lock: "/nix/store/lock".into(), builds: vec![] };
        assert!(report.warning().is_none());
        report.builds.push("cargo-geiger-0.13.0".into());
        let warning = report.warning().unwrap();
        assert!(warning.contains("cargo-geiger-0.13.0"));
        assert!(warning.contains("has not built"));
        assert!(warning.contains("does not mean a package is incompatible"));
    }

    fn follow(url: &str, branch: &str, sekka: bool) -> String {
        let flake = format!(r#"{{ inputs.sekka.url = "{url}"; }}"#);
        let request = Request { inputs: vec!["sekka".into()], sekka, follow: Some(("sekka".into(), branch.into())) };
        let text = prepare_flake(&flake, &request).unwrap();
        edit::string_value(&text, &["inputs", "sekka", "url"]).unwrap().unwrap()
    }

    #[test]
    fn following_main_unpins_the_same_repository() {
        let url = "git+https://github.com/someone/sekka?dir=sub&ref=main&submodules=1";
        let pin = format!("{url}&rev=2111c84ac0b4555518b9482ec436f813d26905ef");
        assert_eq!(follow(&pin, "main", false), url);
        assert_eq!(follow("github:someone/sekka/nightly", "main", false), "github:someone/sekka/main");
    }

    #[test]
    fn following_main_preserves_sekka_fetch_options() {
        let url = "git+https://github.com/bitemyapp/sekka?dir=sub&ref=main&submodules=1";
        let pin = format!("{url}&rev=2111c84ac0b4555518b9482ec436f813d26905ef");
        for sekka_update in [false, true] {
            assert_eq!(follow(&pin, "main", sekka_update), url);
            let chosen = follow("github:bitemyapp/sekka/nightly?dir=sub", "main", sekka_update);
            assert_eq!(chosen, "github:bitemyapp/sekka?dir=sub&ref=main");
            assert!(sekka::early(&chosen));
        }
    }

    #[test]
    fn prepared_branch_is_the_authorized_one() {
        for url in ["github:bitemyapp/sekka/nightly", "github:bitemyapp/sekka/main", sekka::NIGHTLY] {
            assert_eq!(follow(url, "main", true), sekka::EARLY);
            assert_eq!(follow(url, "main", false), sekka::EARLY);
        }
    }

    #[test]
    fn returning_to_nightly_uses_the_final_address_immediately() {
        let pin = "github:bitemyapp/sekka/2111c84ac0b4555518b9482ec436f813d26905ef";
        for (url, expected) in [
            (pin, sekka::NIGHTLY),
            ("github:bitemyapp/sekka/topic", sekka::NIGHTLY),
            ("github:bitemyapp/sekka/topic?dir=sub", "github:bitemyapp/sekka/nightly?dir=sub"),
            (
                "git+https://github.com/bitemyapp/sekka.git?ref=topic&submodules=1",
                "git+https://github.com/bitemyapp/sekka.git?ref=nightly&submodules=1",
            ),
        ] {
            assert_eq!(follow(url, "nightly", true), expected, "{url}");
            assert_eq!(follow(url, "nightly", false), expected, "{url}");
        }
        assert_eq!(follow("github:someone/sekka/topic", "nightly", false), "github:someone/sekka/nightly");
    }
}
