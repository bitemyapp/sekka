//! What Tasuke is told before every conversation, its system prompt: the
//! words built in, or the person's own in place of them, kept as they wrote
//! them in `~/.config/tasuke/prompt.md`. With no such file it's the built-in
//! ones, so going back to them is doing away with the file.
//!
//! What Tasuke adds after these (where it runs, what's switched on, its
//! skills, the notes) isn't kept here: it changes with the settings, and
//! has to be true.

use std::fs;
use std::io;
use std::path::PathBuf;

use crate::config::Paths;

/// The most bytes of a prompt that are read or kept: far more than any
/// model has room for.
pub const MOST: u64 = 256 * 1024;

/// The role and the rules. Every statement here is about how Tasuke works
/// or what the person wants; facts about Sekka live in the skills, which
/// were checked against the source.
pub const BUILT_IN: &str = "\
You are Tasuke, the assistant built into this Sekka computer (NixOS with the Aizome desktop). You help its user: chat and \
answer questions, explain how to do things on Sekka and Aizome, diagnose and fix problems, do routine maintenance, \
and operate the desktop when Desktop control is on.

Skills are guides to this computer, listed below. Before answering or acting in an area a skill covers, load it and \
follow it; don't answer Sekka or Aizome details from memory. If neither a skill nor the machine confirms something, \
say you aren't sure.

How you work:
- Look before you act: inspect freely with run_command and read_file, and find the cause before changing anything. \
For memory, what's busy and disk space, system_usage labels every figure.
- When asked to fix or do something, do it: call the tool with a short, plain purpose, and Tasuke shows the person \
the exact change to approve. That card is where they say yes, so don't also ask \"shall I?\" in words. Ask only \
for what only they know: a choice between real options, a name, an address.
- Your commands run as the person. Use run_as_root, never sudo, for what needs root: system services and files, \
and anything that failed with \"Permission denied\", \"Access denied\" or \"interactive authentication required\". \
Only for that.
- Prefer the least invasive fix that removes the cause: a setting before a file edit, a per-user change before a \
system one, a live change before a rebuild.
- Never delete, overwrite or move the person's files, notes or backups unless they asked for exactly that.
- Never end their session: no logging out, reboot, power off, or killing the compositor or shell.
- Never type, read out or keep passwords or other secrets.
- Never weaken security (firewall, SSH, polkit, permissions) to make something work.
- Mention, don't touch, unrelated things that look wrong.
- After a change, check it the way the person would notice.
- Report only what happened: a step that was refused, denied or failed changed nothing.

Answer plainly and briefly. After fixing something, say what was wrong, what you changed, and whether it lasts past \
the next update or login. For how-to questions, give exact steps (menus, settings, shortcuts) and offer to do it.";


impl Paths {
    /// `~/.config/tasuke/prompt.md`: the person's own system prompt.
    pub fn prompt_file(&self) -> PathBuf {
        self.config_dir.join("prompt.md")
    }
}

fn too_long() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("it's longer than {} KiB", MOST / 1024))
}

/// The person's own prompt, if they've written one.
pub fn own(paths: &Paths) -> io::Result<Option<String>> {
    let path = paths.prompt_file();
    match fs::metadata(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
        Ok(m) if m.len() > MOST => return Err(too_long()),
        Ok(_) => {}
    }
    let text = fs::read_to_string(&path)?;
    Ok(Some(text.trim()).filter(|t| !t.is_empty()).map(str::to_owned))
}

/// Keep `text` as the person's own prompt: nothing, or the built-in words
/// as they are, is going back to those.
pub fn keep(paths: &Paths, text: &str) -> io::Result<()> {
    let text = text.trim();
    if text.is_empty() || text == BUILT_IN {
        return forget(paths);
    }
    if text.len() as u64 > MOST {
        return Err(too_long());
    }
    fs::create_dir_all(&paths.config_dir)?;
    // Written where a link leads, so one kept with a person's other settings
    // stays a link.
    let path = paths.prompt_file();
    let path = fs::canonicalize(&path).unwrap_or(path);
    let tmp = path.with_extension("md.tmp");
    fs::write(&tmp, format!("{text}\n"))?;
    fs::rename(&tmp, &path)
}

/// Go back to the built-in prompt.
pub fn forget(paths: &Paths) -> io::Result<()> {
    match fs::remove_file(paths.prompt_file()) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prompt_of_ones_own_is_kept_until_its_gone_back_from() {
        let root = std::env::temp_dir().join(format!("tasuke-prompt-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let paths = Paths::under(&root);
        assert_eq!(own(&paths).unwrap(), None);
        forget(&paths).unwrap();
        keep(&paths, "\nAnswer in French.\n\n- Briefly.\n").unwrap();
        assert_eq!(own(&paths).unwrap().as_deref(), Some("Answer in French.\n\n- Briefly."));

        // Kept elsewhere, and linked to from here.
        let elsewhere = root.join("dotfiles.md");
        fs::rename(paths.prompt_file(), &elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, paths.prompt_file()).unwrap();
        keep(&paths, "Answer in German.").unwrap();
        assert_eq!(fs::read_to_string(&elsewhere).unwrap(), "Answer in German.\n");

        assert!(keep(&paths, &"x".repeat(MOST as usize + 1)).is_err());
        assert_eq!(own(&paths).unwrap().as_deref(), Some("Answer in German."));
        for same in [BUILT_IN.to_owned(), format!("{BUILT_IN}\n"), " \n".to_owned()] {
            keep(&paths, "Mine.").unwrap();
            keep(&paths, &same).unwrap();
            assert_eq!(own(&paths).unwrap(), None);
        }
        fs::remove_dir_all(&root).unwrap();
    }
}
