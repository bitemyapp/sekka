// SPDX-License-Identifier: MIT OR Apache-2.0
//! How this NixOS system is configured: where its configuration is, whether
//! it is a flake or follows channels, which file Yukimi adds its own file
//! to, and what Yukimi's NixOS module recorded about the running system.
//!
//! The same rules as `nixos-rebuild`: a flake when `/etc/nixos/flake.nix`
//! exists (following it if it links elsewhere), otherwise
//! `/etc/nixos/configuration.nix` built with the channels. The module can
//! name another directory, for a flake kept in a home directory.
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::CONFIG_DIR;

/// What Yukimi's NixOS module records about the running system.
pub const FACTS: &str = "/etc/yukimi/system.json";

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Facts {
    /// The Nixpkgs the running system was built from.
    pub nixpkgs: Option<String>,
    /// The system accepts unfree packages.
    pub allow_unfree: Option<bool>,
    /// Yukimi's own catalog, resolved against this system's package set.
    pub own_catalog: Option<String>,
    /// The directory the configuration is in, when it isn't `/etc/nixos`.
    pub configuration: Option<String>,
    /// Applications to offer besides Yukimi's own.
    #[serde(default)]
    pub catalogs: Vec<CatalogSource>,
    /// The system's own choices Yukimi may change, as the distribution
    /// declares them: Sekka's desktops, default desktop, login screen and
    /// boot splash.
    #[serde(default)]
    pub choices: Vec<Choice>,
}

/// A setting of the configuration Yukimi may change, and to what: the only
/// values it writes are the declared ones.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Choice {
    /// The setting, as a dotted name: `calamares.loginScreen`.
    pub setting: String,
    /// What to call it: "Login screen".
    pub title: String,
    /// Several values (a list of strings), or one (a string).
    #[serde(default)]
    pub many: bool,
    /// A boolean, written as Nix's `true` or `false`; its options and value
    /// are the strings `"true"` and `"false"`.
    #[serde(default)]
    pub boolean: bool,
    /// What it is now, in the running system.
    pub value: ChoiceValue,
    pub options: Vec<ChoiceOption>,
    /// Another choice (a list) its values must be among, as a default
    /// desktop must be one of the desktops. Yukimi offers only those.
    #[serde(default)]
    pub within: Option<String>,
    /// One of the computer's people, or no one (an empty string): who logs
    /// in by themselves. Anyone with an account when it's written may be
    /// chosen, not only the options, which may add values of their own.
    #[serde(default)]
    pub people: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum ChoiceValue {
    One(String),
    Many(Vec<String>),
}

impl ChoiceValue {
    pub fn values(&self) -> Vec<String> {
        match self {
            ChoiceValue::One(v) => vec![v.clone()],
            ChoiceValue::Many(v) => v.clone(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct ChoiceOption {
    pub id: String,
    pub title: String,
    /// What choosing it means, when that needs saying.
    #[serde(default)]
    pub detail: Option<String>,
    /// A value another choice must have for this one to work, as
    /// `SETTING=VALUE`: Aizome's login screen needs Aizome among the
    /// desktops. Yukimi offers it only then.
    #[serde(default)]
    pub needs: Option<String>,
    /// One of the computer's people (or whoever the system has already),
    /// which [`Choice::with_people`] added rather than the system declared.
    #[serde(skip)]
    pub person: bool,
}

impl ChoiceOption {
    /// The setting and value it needs, if any.
    pub fn needs(&self) -> Option<(&str, &str)> {
        self.needs.as_deref().and_then(|n| n.split_once('='))
    }
}

impl Choice {
    /// Whether `values` may be written: declared ones, one for a string or
    /// a boolean (`true` or `false`), at least one and no repeats for a list.
    pub fn allows(&self, values: &[String]) -> Result<(), String> {
        self.allows_people(values, not_a_person)
    }

    /// As [`allows`](Choice::allows), where a `people` choice may also name
    /// no one, or anyone `takes` accepts: someone with an account on this
    /// computer that can log in by itself
    /// ([`people::takes`](crate::people::takes)), which says why not
    /// otherwise.
    pub fn allows_people(&self, values: &[String], takes: impl Fn(&str) -> Result<(), String>) -> Result<(), String> {
        if self.people {
            return match values {
                [] => Ok(()),
                [v] if v.is_empty() || self.options.iter().any(|o| &o.id == v) => Ok(()),
                [v] if crate::people::valid_name(v) => takes(v),
                [v] => not_a_person(v),
                _ => Err(format!("{} takes one person", self.setting)),
            };
        }
        if let Some(bad) = values.iter().find(|v| !self.options.iter().any(|o| &o.id == *v)) {
            return Err(format!("{bad:?} isn't one of the choices for {}", self.setting));
        }
        if self.boolean && (self.many || values.iter().any(|v| v != "true" && v != "false")) {
            return Err(format!("{} is true or false", self.setting));
        }
        match (self.many, values.len()) {
            (false, 1) => Ok(()),
            (false, _) => Err(format!("{} takes one value", self.setting)),
            (true, 0) => Err(format!("{} needs at least one value", self.setting)),
            (true, _) => {
                let mut seen = std::collections::BTreeSet::new();
                match values.iter().find(|v| !seen.insert(*v)) {
                    Some(twice) => Err(format!("{twice:?} is chosen twice for {}", self.setting)),
                    None => Ok(()),
                }
            }
        }
    }

    /// A `people` choice as Yukimi offers it: no one, its own options, then
    /// each of `people` (by full name, when they have one), in place of
    /// any people offered before. Others as they are.
    ///
    /// Whoever the system has already, when they aren't one of those (an
    /// account the configuration names itself, such as a system account, or
    /// one removed since), stays as an option too. Left as it is, it isn't
    /// written again, so it doesn't hold back the other choices; the helper
    /// wouldn't take it anew.
    pub fn with_people(&self, people: &[crate::people::Person]) -> Choice {
        if !self.people {
            return self.clone();
        }
        let option = |id: &str, title: &str, detail: Option<String>, person: bool| ChoiceOption {
            id: id.to_owned(),
            title: title.to_owned(),
            detail,
            needs: None,
            person,
        };
        let mut options = vec![option("", "No one", Some("Everyone signs in at the login screen.".into()), false)];
        options.extend(self.options.iter().filter(|o| !o.id.is_empty() && !o.person).cloned());
        for p in people {
            if options.iter().any(|o| o.id == p.name) {
                continue;
            }
            options.push(match &p.full_name {
                Some(full) => option(&p.name, full, Some(p.name.clone()), true),
                None => option(&p.name, &p.name, None, true),
            });
        }
        if let ChoiceValue::One(current) = &self.value
            && !current.is_empty()
            && !options.iter().any(|o| &o.id == current)
        {
            let detail = "As the configuration has it: not one of the people Yukimi can choose.";
            options.push(option(current, current, Some(detail.into()), true));
        }
        Choice { options, ..self.clone() }
    }

    /// Write `values` for this choice into a NixOS module file, as declared:
    /// a list of strings, a boolean, or a string (for a person, the empty
    /// string when no one is chosen). Shared by the helper and the GUI's
    /// pre-apply diff preview so both produce identical Nix edits.
    pub fn write_into(&self, text: &str, values: &[String]) -> yukimi_config::Result<String> {
        let path: Vec<&str> = self.setting.split('.').collect();
        if self.people {
            yukimi_config::edit::set_string(text, &path, values.first().map_or("", String::as_str))
        } else if self.many {
            yukimi_config::edit::set_string_list(text, &path, values)
        } else if self.boolean {
            yukimi_config::edit::set_bool(text, &path, values.first().is_some_and(|v| v == "true"))
        } else {
            yukimi_config::edit::set_string(text, &path, values.first().map_or("", String::as_str))
        }
    }
}

fn not_a_person(name: &str) -> Result<(), String> {
    Err(format!("{name:?} isn't one of the people on this computer"))
}

/// A catalog of applications that comes with the system, such as an
/// installer's.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct CatalogSource {
    /// A JSON list of applications.
    pub file: String,
    /// The setting, a list of application ids, that installs them; without
    /// one, their packages are installed as Yukimi installs any package.
    pub setting: Option<String>,
    /// What to call the applications installed through the setting, such
    /// as "Apps chosen when installing".
    pub title: Option<String>,
}

impl Facts {
    pub fn read() -> Facts {
        let mut facts: Facts =
            std::fs::read_to_string(FACTS).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
        // A channel's Nixpkgs is recorded where it was found, a link into the
        // store; and a path that is gone (collected) is no use.
        facts.nixpkgs = facts
            .nixpkgs
            .and_then(|path| std::fs::canonicalize(path).ok())
            .map(|path| path.to_string_lossy().into_owned());
        facts
    }

    /// Offer `people` in its `people` choices, as [`Choice::with_people`].
    pub fn offer_people(&mut self, people: &[crate::people::Person]) {
        for choice in &mut self.choices {
            *choice = choice.with_people(people);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Built from a flake's `nixosConfigurations`, with its inputs pinned in
    /// `flake.lock`.
    Flake,
    /// Built from `configuration.nix` with the Nixpkgs of root's channels.
    Channels,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Setup {
    pub kind: Kind,
    /// The directory the configuration is in.
    pub dir: PathBuf,
    /// The configuration file Yukimi's own file is imported from, and whose
    /// package lists it shows: `configuration.nix`, or for a flake without
    /// one, the file that imports the hardware configuration.
    pub main: Option<PathBuf>,
    /// The `nixosConfigurations` entry for this computer: its host name.
    pub host: String,
    /// The directory is in a Git work tree, where a flake sees only files
    /// Git knows about.
    pub git: bool,
    pub facts: Facts,
}

impl Setup {
    /// This system's setup.
    pub fn detect() -> Setup {
        Setup::detect_in(Path::new(CONFIG_DIR), Facts::read(), &crate::info::hostname())
    }

    /// The setup of a system configured in `etc_nixos`.
    pub fn detect_in(etc_nixos: &Path, facts: Facts, host: &str) -> Setup {
        let dir = facts
            .configuration
            .as_deref()
            .map(PathBuf::from)
            .filter(|dir| dir.is_dir())
            .or_else(|| {
                let flake = etc_nixos.join("flake.nix");
                flake.exists().then(|| std::fs::canonicalize(&flake).ok()?.parent().map(Path::to_path_buf)).flatten()
            })
            .unwrap_or_else(|| etc_nixos.to_path_buf());
        let kind = if dir.join("flake.nix").exists() { Kind::Flake } else { Kind::Channels };
        let main = Some(dir.join("configuration.nix"))
            .filter(|file| file.is_file())
            .or_else(|| (kind == Kind::Flake).then(|| find_main(&dir, host)).flatten());
        let git = dir.ancestors().any(|d| d.join(".git").exists());
        Setup { kind, dir, main, host: host.to_owned(), git, facts }
    }

    /// The flake reference of the configuration, as `nixos-rebuild` would
    /// use it: the directory, which Nix reads through Git when it is in a
    /// work tree.
    pub fn flake(&self) -> String {
        self.dir.to_string_lossy().into_owned()
    }

    /// Where Yukimi keeps what it installs for everyone: `yukimi.nix` next
    /// to the main configuration file.
    pub fn packages_file(&self) -> Option<PathBuf> {
        Some(self.main.as_ref()?.parent()?.join(yukimi_config::packages::FILE))
    }

    /// The main configuration file, relative to the configuration's
    /// directory, for saying where something is.
    pub fn main_name(&self) -> Option<String> {
        let main = self.main.as_ref()?;
        Some(main.strip_prefix(&self.dir).unwrap_or(main).to_string_lossy().into_owned())
    }
}

/// A flake's main configuration file: the `.nix` file that imports
/// `hardware-configuration.nix`, preferring one in a directory named after
/// this computer when there are several.
fn find_main(dir: &Path, host: &str) -> Option<PathBuf> {
    let mut found = Vec::new();
    walk(dir, 0, &mut found);
    let candidates: Vec<PathBuf> = found
        .into_iter()
        .filter(|file| {
            std::fs::read_to_string(file).is_ok_and(|text| {
                text.lines()
                    .any(|line| !line.trim_start().starts_with('#') && line.contains("hardware-configuration.nix"))
            })
        })
        .collect();
    let for_host: Vec<&PathBuf> = candidates
        .iter()
        .filter(|file| !host.is_empty() && file.strip_prefix(dir).is_ok_and(|p| p.iter().any(|part| part == host)))
        .collect();
    match (for_host.as_slice(), candidates.as_slice()) {
        ([one], _) => Some((*one).clone()),
        (_, [one]) => Some(one.clone()),
        _ => None,
    }
}

/// `.nix` files a few directories deep, without hidden directories, build
/// results or the files that can't be the main one.
fn walk(dir: &Path, depth: usize, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    // A configuration has a few dozen files; a directory with far more
    // isn't searched through to the end.
    for entry in entries.flatten().take(500) {
        if found.len() >= 500 {
            return;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || name.starts_with("result") {
            continue;
        }
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() && depth < 3 {
            walk(&entry.path(), depth + 1, found);
        } else if kind.is_file()
            && name.ends_with(".nix")
            && !matches!(name.as_str(), "flake.nix" | "hardware-configuration.nix" | "yukimi.nix")
        {
            found.push(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("yukimi-setup-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (path, text) in files {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        dir
    }

    #[test]
    fn channels_with_configuration_nix() {
        let dir = tree("channels", &[("configuration.nix", "{ imports = [ ./hardware-configuration.nix ]; }")]);
        let setup = Setup::detect_in(&dir, Facts::default(), "acer");
        assert_eq!(setup.kind, Kind::Channels);
        assert_eq!(setup.main, Some(dir.join("configuration.nix")));
        assert_eq!(setup.packages_file(), Some(dir.join("yukimi.nix")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn flakes_with_hosts() {
        let dir = tree(
            "hosts",
            &[
                ("flake.nix", "{ }"),
                ("hosts/acer/default.nix", "{ imports = [ ./hardware-configuration.nix ../common.nix ]; }"),
                ("hosts/pi/default.nix", "{ imports = [ ./hardware-configuration.nix ]; }"),
                ("hosts/common.nix", "{ }"),
                ("modules/old.nix", "# ./hardware-configuration.nix\n{ }"),
            ],
        );
        let setup = Setup::detect_in(&dir, Facts::default(), "acer");
        assert_eq!(setup.kind, Kind::Flake);
        assert_eq!(setup.main, Some(dir.join("hosts/acer/default.nix")));
        assert_eq!(setup.main_name().as_deref(), Some("hosts/acer/default.nix"));
        assert_eq!(setup.packages_file(), Some(dir.join("hosts/acer/yukimi.nix")));
        // Two hosts, neither of them this one: Yukimi can't tell.
        assert_eq!(Setup::detect_in(&dir, Facts::default(), "laptop").main, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_module_can_name_the_directory() {
        let elsewhere = tree("elsewhere", &[("flake.nix", "{ }"), ("configuration.nix", "{ }")]);
        let etc = std::env::temp_dir().join(format!("yukimi-setup-etc-{}", std::process::id()));
        let facts = Facts { configuration: Some(elsewhere.to_string_lossy().into_owned()), ..Facts::default() };
        let setup = Setup::detect_in(&etc, facts, "acer");
        assert_eq!((setup.kind, setup.dir.clone()), (Kind::Flake, elsewhere.clone()));
        assert_eq!(setup.flake(), elsewhere.to_string_lossy());
        let _ = std::fs::remove_dir_all(&elsewhere);
    }

    #[test]
    fn facts_from_the_module() {
        let facts: Facts = serde_json::from_str(
            r#"{"nixpkgs":"/nix/store/0123456789abcdfghijklmnpqrsvwxyz-source","allowUnfree":true,
               "configuration":null,"catalogs":[{"file":"/nix/store/x-applications.json","setting":"calamares.applications","title":null}]}"#,
        )
        .unwrap();
        assert_eq!(facts.allow_unfree, Some(true));
        assert_eq!(facts.catalogs[0].setting.as_deref(), Some("calamares.applications"));
        assert_eq!(serde_json::from_str::<Facts>("{}").unwrap(), Facts::default());
    }

    #[test]
    fn choices_say_what_may_be_written() {
        let facts: Facts = serde_json::from_str(
            r#"{"choices":[
              {"setting":"calamares.desktops","title":"Desktops","many":true,"value":["aizome","gnome"],
               "options":[{"id":"aizome","title":"Aizome"},{"id":"gnome","title":"GNOME"},{"id":"tatami","title":"Tatami"}]},
              {"setting":"calamares.loginScreen","title":"Login screen","value":"auto",
               "options":[{"id":"auto","title":"Automatic"},{"id":"aizome","title":"Aizome","detail":"GNOME can't lock",
                           "needs":"calamares.desktops=aizome"}]},
              {"setting":"calamares.defaultDesktop","title":"Default desktop","value":"aizome","within":"calamares.desktops",
               "options":[{"id":"aizome","title":"Aizome","detail":null,"needs":null}]}]}"#,
        )
        .unwrap();
        let (desktops, login) = (&facts.choices[0], &facts.choices[1]);
        assert_eq!(desktops.value.values(), ["aizome", "gnome"]);
        assert_eq!(login.value, ChoiceValue::One("auto".into()));
        assert_eq!(login.options[1].detail.as_deref(), Some("GNOME can't lock"));
        let v = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert!(login.allows(&v(&["aizome"])).is_ok());
        assert!(login.allows(&v(&["gdm"])).is_err(), "not declared");
        assert!(login.allows(&v(&["auto", "aizome"])).is_err(), "one value");
        assert!(desktops.allows(&v(&["aizome", "tatami"])).is_ok());
        assert!(desktops.allows(&v(&[])).is_err(), "at least one");
        assert!(desktops.allows(&v(&["aizome", "aizome"])).is_err(), "twice");
        assert_eq!(login.options[1].needs(), Some(("calamares.desktops", "aizome")));
        assert_eq!((login.options[0].needs(), login.within.as_deref()), (None, None));
        assert_eq!(facts.choices[2].within.as_deref(), Some("calamares.desktops"));
        assert!(!login.boolean);
    }

    #[test]
    fn a_boolean_choice_is_true_or_false() {
        let facts: Facts = serde_json::from_str(
            r#"{"choices":[
              {"setting":"calamares.bootSplash.enable","title":"Boot splash","boolean":true,"value":"false",
               "options":[{"id":"true","title":"On"},{"id":"false","title":"Off"}]},
              {"setting":"x.y","title":"Wrong","boolean":true,"value":"on",
               "options":[{"id":"on","title":"On"},{"id":"off","title":"Off"}]}]}"#,
        )
        .unwrap();
        let (splash, wrong) = (&facts.choices[0], &facts.choices[1]);
        assert!(splash.boolean);
        assert_eq!(splash.value, ChoiceValue::One("false".into()));
        let v = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert!(splash.allows(&v(&["true"])).is_ok());
        assert!(splash.allows(&v(&["true", "false"])).is_err(), "one value");
        assert!(splash.allows(&v(&["yes"])).is_err(), "not declared");
        assert!(wrong.allows(&v(&["on"])).is_err(), "declared, but not true or false");
    }

    #[test]
    fn a_people_choice_is_anyone_with_an_account_or_no_one() {
        use crate::people::Person;
        let facts: Facts = serde_json::from_str(
            r#"{"choices":[{"setting":"calamares.autoLogin","title":"Log in automatically","people":true,
                "value":"","options":[]}]}"#,
        )
        .unwrap();
        let login = &facts.choices[0];
        assert!(login.people);
        let v = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        // Whom the computer takes, and why not the others: `lee` has an
        // account that can't log in by itself yet.
        let here = |name: &str| match name {
            "adama" | "kara" => Ok(()),
            "lee" => Err("lee has to set a password at their next login".to_owned()),
            _ => Err(format!("{name:?} isn't one of the people on this computer")),
        };
        assert!(login.allows_people(&v(&["kara"]), here).is_ok(), "added after the system was built");
        assert!(login.allows_people(&v(&[]), here).is_ok(), "no one");
        assert!(login.allows_people(&v(&[""]), here).is_ok(), "no one, as the empty value");
        assert!(login.allows_people(&v(&["starbuck"]), here).is_err(), "no such account");
        assert_eq!(
            login.allows_people(&v(&["lee"]), here),
            Err("lee has to set a password at their next login".to_owned()),
            "the reason reaches whoever chose them"
        );
        assert!(login.allows_people(&v(&["Lee"]), here).unwrap_err().contains("isn't one of the people"));
        assert!(login.allows_people(&v(&["adama", "kara"]), here).is_err(), "one person");
        assert!(login.allows(&v(&["adama"])).is_err(), "only with the computer's people");
        // As Yukimi offers it: no one first, then each person.
        let people = [
            Person { name: "adama".into(), full_name: Some("William Adama".into()) },
            Person { name: "kara".into(), full_name: None },
        ];
        let offered = login.with_people(&people);
        let ids: Vec<&str> = offered.options.iter().map(|o| o.id.as_str()).collect();
        let titles: Vec<&str> = offered.options.iter().map(|o| o.title.as_str()).collect();
        assert_eq!(ids, ["", "adama", "kara"]);
        assert_eq!(titles, ["No one", "William Adama", "kara"]);
        assert!(offered.allows(&v(&["kara"])).is_ok());
        assert!(offered.allows(&v(&["starbuck"])).is_err());
        assert_eq!(login.value.values(), [""]);
        // Offered again once kara's account is gone: only who has one now.
        let again = offered.with_people(&people[..1]);
        let ids: Vec<&str> = again.options.iter().map(|o| o.id.as_str()).collect();
        assert_eq!(ids, ["", "adama"]);
        assert!(again.allows(&v(&["kara"])).is_err());
        // Whoever the system has already stays an option when they aren't
        // one of the people (a system account the configuration names): what
        // is already so is no problem to leave. Once they are, they show as
        // anyone does.
        let kiosk = Choice { value: ChoiceValue::One("kiosk".into()), ..login.clone() };
        let offered = kiosk.with_people(&people);
        let ids: Vec<&str> = offered.options.iter().map(|o| o.id.as_str()).collect();
        assert_eq!(ids, ["", "adama", "kara", "kiosk"]);
        assert!(offered.allows(&v(&["kiosk"])).is_ok());
        assert!(kiosk.allows_people(&v(&["kiosk"]), here).is_err(), "the helper wouldn't take it anew");
        let listed = [people[0].clone(), Person { name: "kiosk".into(), full_name: Some("Kiosk".into()) }];
        let titles: Vec<String> = offered.with_people(&listed).options.into_iter().map(|o| o.title).collect();
        assert_eq!(titles, ["No one", "William Adama", "Kiosk"]);
    }
}
