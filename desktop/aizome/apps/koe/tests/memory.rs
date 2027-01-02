//! Koe's memory on an NVIDIA card over an evening of dictation, by hand
//! (docs/koe.md, "Memory on NVIDIA cards"). The daemon runs with its own
//! runtime directory and a fixture microphone.
use anyhow::{Context, Result, ensure};
use koe::{
    config::{Config, OutputMode},
    ipc,
    protocol::{Action, Phase, Request, Status},
};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::Duration,
};

/// Enough for the driver to have built its busy shaders again: without the
/// patch the memory first jumped after 10 to 70 dictations.
const DICTATIONS: usize = 200;
/// What those may add, in MiB. Koe added up to 400 with the patch, 800 or more
/// with its shader edit alone, and 1,500 or more without it.
const GROWTH: u64 = 600;

struct Daemon(Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The card memory `pid` holds, in MiB, as the driver counts it: what it keeps
/// for shaders isn't in anything the process can ask Vulkan.
fn card_memory(pid: u32) -> Result<u64> {
    let output = Command::new("nvidia-smi")
        .args(["--query-compute-apps=pid,used_memory", "--format=csv,noheader,nounits"])
        .output()
        .context("running nvidia-smi")?;
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.split_once(", "))
        .find(|(process, _)| process.parse() == Ok(pid))
        .context("Koe isn't on an NVIDIA card")?
        .1
        .trim()
        .parse()
        .context("nvidia-smi's memory")
}

async fn wait(socket: &Path, what: &str, done: impl Fn(&Status) -> bool) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let status = ipc::request(socket, &Request::new(Action::Status)).await?.status;
            ensure!(status.phase != Phase::Error, "{:?}", status.error);
            if done(&status) {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .with_context(|| format!("waiting for {what}"))?
}

#[tokio::test]
#[ignore = "requires an NVIDIA card, KOE_TEST_KOE (the package's, with Vulkan), KOE_TEST_MODEL and KOE_TEST_WAV"]
async fn card_memory_stays_small() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let bin = root.join("bin");
    fs::create_dir(&bin)?;
    let samples = koe::audio::read_wav(&PathBuf::from(std::env::var("KOE_TEST_WAV")?), 60)?;
    let spoken_ms = samples.len() as u64 * 1000 / 16000;
    let pcm: Vec<u8> = samples.iter().flat_map(|s| ((s * 32767.0) as i16).to_ne_bytes()).collect();
    fs::write(root.join("samples.raw"), pcm)?;
    let shell = std::env::split_paths(&std::env::var_os("PATH").context("PATH unset")?)
        .map(|dir| dir.join("sh"))
        .find(|path| path.is_file())
        .context("sh missing")?;
    let microphone = bin.join("pw-record");
    fs::write(&microphone, format!("#!{}\ncat \"$KOE_TEST_PCM\"\nexec sleep 60\n", shell.display()))?;
    fs::set_permissions(&microphone, fs::Permissions::from_mode(0o700))?;

    let mut config = Config::default();
    config.engine.model = PathBuf::from(std::env::var("KOE_TEST_MODEL")?);
    config.engine.gpu = true;
    config.output.mode = OutputMode::None;
    config.output.notify = false;
    config.tray.enabled = false;
    let config_path = root.join("koe.toml");
    fs::write(&config_path, toml::to_string(&config)?)?;
    let socket = root.join("koe/control.sock");
    let daemon = Daemon(
        Command::new(std::env::var("KOE_TEST_KOE").context("KOE_TEST_KOE unset")?)
            .arg("--config")
            .arg(&config_path)
            .arg("--socket")
            .arg(&socket)
            .arg("daemon")
            .env("PATH", format!("{}:{}", bin.display(), std::env::var("PATH")?))
            .env("KOE_TEST_PCM", root.join("samples.raw"))
            .env("XDG_DATA_HOME", root.join("data"))
            .env_remove("AIZOME_SOCKET")
            .env_remove("AIZOME_SHELL_SOCKET")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    );
    tokio::time::timeout(Duration::from_secs(15), async {
        while !socket.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .context("waiting for Koe's socket")?;
    wait(&socket, "the model", |status| status.model_loaded && status.phase == Phase::Idle).await?;

    let first = card_memory(daemon.0.id())?;
    println!("ready: {first} MiB");
    let mut last = first;
    for dictation in 1..=DICTATIONS {
        ensure!(ipc::request(&socket, &Request::new(Action::Start)).await?.ok, "start refused");
        wait(&socket, "the microphone", |status| status.elapsed_ms + 200 >= spoken_ms).await?;
        ensure!(ipc::request(&socket, &Request::new(Action::Stop)).await?.ok, "stop refused");
        wait(&socket, "recognition", |status| status.phase == Phase::Idle).await?;
        let now = card_memory(daemon.0.id())?;
        if now != last {
            println!("after {dictation}: {now} MiB");
            last = now;
        }
        ensure!(now <= first + GROWTH, "{first} MiB grew to {now} after {dictation} dictations");
    }
    Ok(())
}
