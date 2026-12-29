// SPDX-License-Identifier: MIT OR Apache-2.0
//! Applications to offer before anything is searched for: a few dozen
//! well-known ones with friendly names, descriptions and categories.
//!
//! Yukimi has its own catalog, whose applications it installs as it
//! installs any package (or, for those that need more, by switching on
//! their NixOS program). A system can bring catalogs of its own through
//! Yukimi's NixOS module, as an installer does for the applications it
//! offered: those are installed through a setting of the system's, a list
//! of application ids, and take the place of Yukimi's own entries for the
//! same applications.
//!
//! An application that needs its NixOS program needs it however it is
//! found: a search for Steam's package installs the catalog's Steam, never
//! the package alone, which stops before its window opens without the
//! 32-bit graphics drivers its program switches on.
use serde::Deserialize;

use crate::setup::{CatalogSource, Facts};

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Application {
    pub id: String,
    pub name: String,
    pub description: String,
    pub category: String,
    /// The packages it installs, as attributes in Nixpkgs.
    #[serde(default)]
    pub packages: Vec<String>,
    /// The NixOS program it switches on, for applications that need more
    /// than their package: `steam`.
    #[serde(default)]
    pub program: Option<String>,
    /// What its program sets up that the package alone can't, to say why it
    /// can only be installed for everyone: `32-bit graphics drivers and
    /// device rules for its controllers`.
    #[serde(default)]
    pub needs: Option<String>,
    #[serde(default)]
    pub unfree: bool,
    /// Other applications this one selects too.
    #[serde(default)]
    pub requires: Vec<String>,
    /// Why this system's package sources cannot install it, when known.
    #[serde(default)]
    pub unavailable: Option<String>,
    /// For applications from a system's catalog, the setting that installs
    /// them, such as `calamares.applications`.
    #[serde(skip)]
    pub setting: Option<String>,
}

impl Application {
    /// The names its packages and program go by in a store path: what to
    /// look for in the running system to tell whether it is installed.
    pub fn names(&self) -> Vec<&str> {
        let mut names: Vec<&str> = self.packages.iter().map(|p| p.rsplit('.').next().unwrap_or(p)).collect();
        names.extend(self.program.as_deref());
        names
    }

    /// Whether a search names this application: what was typed begins its
    /// name, its id, one of its packages or its program, or a word in any
    /// of them. A single letter names nothing.
    pub fn matches(&self, query: &str) -> bool {
        let query = query.trim().to_lowercase();
        if query.chars().count() < 2 {
            return false;
        }
        let begins = |text: &str| {
            let text = text.to_lowercase();
            text.starts_with(&query)
                || text.match_indices(&query).any(|(i, _)| text[..i].ends_with([' ', '-', '_', '.']))
        };
        [&self.name, &self.id].into_iter().chain(&self.packages).chain(&self.program).any(|t| begins(t))
    }
}

/// The application to install in place of a Nixpkgs package that can't be
/// installed on its own: one that switches on a NixOS program, whose
/// program or one of whose packages it is.
pub fn needing_system<'a>(catalog: &'a [Application], attr: &str) -> Option<&'a Application> {
    catalog
        .iter()
        .find(|a| a.program.as_deref().is_some_and(|program| program == attr || a.packages.iter().any(|p| p == attr)))
}

/// Yukimi's own catalog.
pub fn own() -> Vec<Application> {
    parse(include_str!("../data/applications.json")).unwrap_or_default()
}

pub fn parse(text: &str) -> Option<Vec<Application>> {
    serde_json::from_str(text).ok()
}

/// Yukimi's catalog and the system's, with the system's entries in place of
/// Yukimi's for the same application (the same name, or the same first
/// package). An entry taking the place of one that switches on a program
/// keeps that program, and what it needs: the system's setting installs
/// Steam, and Steam still can't be installed as its package alone.
pub fn load(sources: &[CatalogSource]) -> Vec<Application> {
    merge(own(), sources)
}

/// Prefer metadata resolved by the running system's Nix modules. Older systems
/// keep the embedded catalog until their next successful system update.
pub fn for_system(facts: &Facts) -> Vec<Application> {
    let own = facts
        .own_catalog
        .as_ref()
        .and_then(|file| std::fs::read_to_string(file).ok())
        .and_then(|text| parse(&text))
        .unwrap_or_else(own);
    merge(own, &facts.catalogs)
}

fn merge(own: Vec<Application>, sources: &[CatalogSource]) -> Vec<Application> {
    let mut theirs: Vec<Application> = Vec::new();
    for source in sources {
        let setting = source.setting.clone();
        if setting.as_deref().is_some_and(|s| !valid_setting(s)) {
            continue;
        }
        let Some(apps) = std::fs::read_to_string(&source.file).ok().and_then(|text| parse(&text)) else {
            continue;
        };
        theirs.extend(
            apps.into_iter().filter(|a| valid_id(&a.id)).map(|a| Application { setting: setting.clone(), ..a }),
        );
    }
    let same = |a: &Application, b: &Application| {
        a.name.eq_ignore_ascii_case(&b.name) || (!a.packages.is_empty() && a.packages.first() == b.packages.first())
    };
    for app in theirs.iter_mut().filter(|a| a.program.is_none()) {
        if let Some(mine) = own.iter().find(|mine| mine.program.is_some() && same(mine, app)) {
            app.program = mine.program.clone();
            app.needs = app.needs.take().or_else(|| mine.needs.clone());
        }
    }
    let mut all: Vec<Application> = own.into_iter().filter(|mine| !theirs.iter().any(|t| same(mine, t))).collect();
    // The system's applications come first: someone chose to offer them.
    theirs.append(&mut all);
    theirs
}

/// Existing ids plus `add_id` and every application it transitively requires
/// in the same setting, without duplicates.
pub fn with_requires(apps: &[Application], setting: &str, existing: &[String], add_id: &str) -> Vec<String> {
    let mut ids = existing.to_vec();
    if !ids.iter().any(|id| id == add_id) {
        ids.push(add_id.to_owned());
    }
    loop {
        let before = ids.len();
        let current = ids.clone();
        for id in &current {
            if let Some(app) = apps.iter().find(|a| a.id == *id && a.setting.as_deref() == Some(setting)) {
                for req in &app.requires {
                    if !ids.contains(req) {
                        ids.push(req.clone());
                    }
                }
            }
        }
        if ids.len() == before {
            break;
        }
    }
    ids
}

/// Selected applications in `setting` that require `id`.
pub fn dependents<'a>(apps: &'a [Application], setting: &str, selected: &[String], id: &str) -> Vec<&'a Application> {
    apps.iter()
        .filter(|a| {
            a.setting.as_deref() == Some(setting)
                && selected.iter().any(|s| s == &a.id)
                && a.requires.iter().any(|req| req == id)
        })
        .collect()
}

/// Refuse new unavailable selections or broken `requires` dependencies before
/// the helper writes configuration. Existing selections may be removed,
/// including after their source disappears, unless another kept application
/// requires them.
pub fn validate_selection(
    apps: &[Application],
    setting: &str,
    previous: &[String],
    requested: &[String],
) -> Result<(), String> {
    for id in requested.iter().filter(|id| !previous.contains(id)) {
        let app = apps
            .iter()
            .find(|a| a.id == *id && a.setting.as_deref() == Some(setting))
            .ok_or_else(|| format!("{id} isn't an application offered through {setting}"))?;
        if let Some(reason) = &app.unavailable {
            return Err(format!("{}: {reason}", app.name));
        }
    }
    for id in requested {
        let Some(app) = apps.iter().find(|a| a.id == *id && a.setting.as_deref() == Some(setting)) else {
            continue;
        };
        for req in &app.requires {
            if !requested.contains(req) && (!previous.contains(id) || previous.contains(req)) {
                let req_name = apps
                    .iter()
                    .find(|a| a.id == *req && a.setting.as_deref() == Some(setting))
                    .map_or(req.as_str(), |a| a.name.as_str());
                if previous.contains(req) {
                    return Err(format!("{} requires {req_name}. Remove {} first.", app.name, app.name));
                }
                return Err(format!("{} requires {req_name}.", app.name));
            }
        }
    }
    Ok(())
}

/// The embedded catalog installs packages/programs directly, without a setting.
pub fn validate_standalone(
    apps: &[Application],
    previous: &yukimi_config::packages::Choices,
    requested: &yukimi_config::packages::Choices,
) -> Result<(), String> {
    for app in apps.iter().filter(|a| a.setting.is_none()) {
        let added_program =
            app.program.as_ref().is_some_and(|p| requested.programs.contains(p) && !previous.programs.contains(p));
        let added_packages = !app.packages.is_empty()
            && app.packages.iter().all(|p| requested.packages.contains(p))
            && app.packages.iter().any(|p| !previous.packages.contains(p));
        if (added_program || added_packages)
            && let Some(reason) = &app.unavailable
        {
            return Err(format!("{}: {reason}", app.name));
        }
    }
    Ok(())
}

/// Whether an id is one Yukimi will write into the configuration.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Whether a setting is a plain dotted name Yukimi will look for.
pub fn valid_setting(setting: &str) -> bool {
    setting.split('.').count() >= 2 && setting.split('.').all(yukimi_config::packages::valid_identifier)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_catalog_is_sound() {
        let apps = own();
        assert!(apps.len() >= 40, "{}", apps.len());
        for app in &apps {
            assert!(valid_id(&app.id), "{}", app.id);
            assert!(!app.packages.is_empty() || app.program.is_some(), "{} installs nothing", app.id);
            for package in &app.packages {
                assert!(yukimi_config::packages::valid_attribute(package), "{package}");
            }
            if let Some(program) = &app.program {
                assert!(yukimi_config::packages::valid_identifier(program), "{program}");
                assert!(app.needs.is_some(), "{} doesn't say what its program sets up", app.id);
            }
            assert!(app.setting.is_none());
        }
        let mut ids: Vec<&str> = apps.iter().map(|a| a.id.as_str()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), apps.len(), "ids repeat");
    }

    /// Yukimi's catalog with a system's, installed through
    /// `calamares.applications`, read from a file of its own.
    fn with_system_catalog(test: &str, json: &str) -> Vec<Application> {
        let dir = std::env::temp_dir().join(format!("yukimi-catalog-{test}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("applications.json");
        std::fs::write(&file, json).unwrap();
        let sources = [CatalogSource {
            file: file.to_string_lossy().into_owned(),
            setting: Some("calamares.applications".into()),
            title: None,
        }];
        let apps = load(&sources);
        let _ = std::fs::remove_dir_all(&dir);
        apps
    }

    #[test]
    fn reads_an_installers_catalog_in_place_of_its_own() {
        let apps = with_system_catalog(
            "installer",
            r#"[{"id":"firefox","name":"Firefox","description":"Browse.","category":"Browsers","packages":["firefox"]},
                {"id":"rustup","name":"Rustup","description":"Toolchains.","category":"Development tools","packages":["rustup"],"requires":["build-tools"]},
                {"id":"uta","name":"Uta for YouTube Music","description":"Downloads when selected.","category":"Media & creativity","source":"sekka","packages":["uta"],"preload":false,"platforms":["x86_64-linux","aarch64-linux"]},
                {"id":"Bad Id","name":"Bad","description":"","category":"x"}]"#,
        );
        let firefoxes: Vec<&Application> = apps.iter().filter(|a| a.name == "Firefox").collect();
        assert_eq!(firefoxes.len(), 1);
        assert_eq!(firefoxes[0].setting.as_deref(), Some("calamares.applications"));
        assert_eq!(apps[1].requires, vec!["build-tools"]);
        let uta = apps.iter().find(|app| app.id == "uta").unwrap();
        assert_eq!(uta.setting.as_deref(), Some("calamares.applications"));
        assert!(uta.matches("uta") && uta.matches("youtube"));
        assert!(!uta.unfree);
        assert!(!apps.iter().any(|a| a.id == "Bad Id"));
        assert!(apps.iter().any(|a| a.id == "steam" && a.program.as_deref() == Some("steam")));
        assert!(valid_setting("calamares.applications") && !valid_setting("x") && !valid_setting("a.${b}"));
    }

    #[test]
    fn a_programs_package_belongs_to_its_application() {
        let apps = own();
        let steam = needing_system(&apps, "steam").expect("Steam's package needs its program");
        assert_eq!(steam.id, "steam");
        assert_eq!(steam.program.as_deref(), Some("steam"));
        assert!(steam.setting.is_none());
        assert!(steam.needs.as_deref().is_some_and(|n| n.contains("32-bit graphics")));
        assert_eq!(needing_system(&apps, "localsend").map(|a| a.id.as_str()), Some("localsend"));
    }

    #[test]
    fn ordinary_packages_install_on_their_own() {
        let apps = own();
        // Catalog applications without a program, Steam's relatives, and
        // packages the catalog doesn't know.
        for attr in
            ["firefox", "lutris", "kdePackages.kdenlive", "steam-run", "steam-unwrapped", "steamcmd", "htop", ""]
        {
            assert!(needing_system(&apps, attr).is_none(), "{attr}");
        }
    }

    #[test]
    fn an_installers_steam_keeps_its_program() {
        // Genkan offers Steam by its package and switches on programs.steam
        // through its own setting.
        let apps = with_system_catalog(
            "steam",
            r#"[{"id":"firefox","name":"Firefox","description":"Browse.","category":"Browsers","packages":["firefox"]},
                {"id":"steam","name":"Steam","description":"Play.","category":"Gaming","packages":["steam"],"unfree":true}]"#,
        );
        assert_eq!(apps.iter().filter(|a| a.name == "Steam").count(), 1);
        let steam = needing_system(&apps, "steam").expect("the installer's Steam");
        assert_eq!(steam.setting.as_deref(), Some("calamares.applications"));
        assert_eq!(steam.category, "Gaming");
        assert_eq!(steam.program.as_deref(), Some("steam"));
        assert_eq!(steam.needs, own().into_iter().find(|a| a.id == "steam").unwrap().needs);
        assert!(needing_system(&apps, "firefox").is_none());
        assert!(apps.iter().find(|a| a.id == "firefox").is_some_and(|a| a.program.is_none()));
    }

    #[test]
    fn searches_name_applications() {
        let apps = own();
        let found = |query: &str| apps.iter().filter(|a| a.matches(query)).map(|a| a.id.as_str()).collect::<Vec<_>>();
        assert_eq!(found("steam"), ["steam"]);
        assert_eq!(found(" STEAM "), ["steam"]);
        assert_eq!(found("fire"), ["firefox"]);
        assert_eq!(found("studio"), ["obs-studio", "vscode"]);
        assert_eq!(found("editor"), ["zed"]);
        assert!(found("eam").is_empty(), "not at the start of a word");
        assert!(found("s").is_empty() && found("  ").is_empty());
    }

    #[test]
    fn unavailable_catalog_entries_override_installable_defaults_and_remain_removable() {
        let apps = with_system_catalog(
            "unavailable",
            r#"[{"id":"discord","name":"Discord","description":"Chat.","category":"Communication",
                 "packages":["discord"],"unavailable":"Not available for aarch64-linux."}]"#,
        );
        let discord = apps.iter().find(|a| a.id == "discord").unwrap();
        assert!(discord.unavailable.as_ref().unwrap().contains("aarch64-linux"));
        assert_eq!(apps.iter().filter(|a| a.id == "discord").count(), 1);
        let requested = vec!["discord".into()];
        assert!(validate_selection(&apps, "calamares.applications", &[], &requested).unwrap_err().contains("Discord"));
        assert!(validate_selection(&apps, "calamares.applications", &requested, &requested).is_ok());
        assert!(validate_selection(&apps, "calamares.applications", &requested, &[]).is_ok());
        assert!(validate_selection(&apps, "another.setting", &[], &requested).is_err());
        assert!(validate_selection(&apps, "calamares.applications", &[], &["unknown".into()]).is_err());
    }

    #[test]
    fn required_companions_must_be_installed_and_cannot_be_removed_while_needed() {
        let apps = with_system_catalog(
            "edutainment",
            r#"[{"id":"sekka-kids","name":"Sekka Kids","description":"Profiles.","category":"Edutainment","packages":["sekka-kids"]},
                {"id":"anzan","name":"Anzan","description":"Abacus.","category":"Edutainment","packages":["sekka-anzan"],"requires":["sekka-kids"]},
                {"id":"ondoku","name":"Ondoku","description":"Reading.","category":"Edutainment","packages":["sekka-ondoku"],"requires":["sekka-kids"]}]"#,
        );
        let setting = "calamares.applications";
        let added = with_requires(&apps, setting, &[], "anzan");
        assert_eq!(added, ["anzan", "sekka-kids"]);
        assert!(validate_selection(&apps, setting, &[], &added).is_ok());
        // Adding Anzan without Sekka Kids is rejected.
        let err = validate_selection(&apps, setting, &[], &["anzan".into()]).unwrap_err();
        assert!(err.contains("Anzan") && err.contains("Sekka Kids"), "{err}");
        // Removing Sekka Kids while Anzan remains is rejected.
        let err = validate_selection(&apps, setting, &added, &["anzan".into()]).unwrap_err();
        assert!(err.contains("Anzan") && err.contains("Sekka Kids") && err.contains("Remove Anzan first"), "{err}");
        // Dependents lists every kept app that requires Sekka Kids.
        let both = vec!["sekka-kids".into(), "anzan".into(), "ondoku".into()];
        let deps: Vec<&str> =
            dependents(&apps, setting, &both, "sekka-kids").into_iter().map(|a| a.id.as_str()).collect();
        assert_eq!(deps, ["anzan", "ondoku"]);
        // Removing Anzan while keeping Sekka Kids, or removing both, is allowed.
        assert!(validate_selection(&apps, setting, &added, &["sekka-kids".into()]).is_ok());
        assert!(validate_selection(&apps, setting, &added, &[]).is_ok());
    }

    #[test]
    fn system_resolved_own_catalog_blocks_packages_and_programs() {
        use yukimi_config::packages::Choices;
        let dir = std::env::temp_dir().join(format!("yukimi-own-catalog-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("own.json");
        std::fs::write(
            &file,
            r#"[
            {"id":"discord","name":"Discord","description":"Chat.","category":"Communication",
             "packages":["discord"],"unavailable":"Not available for aarch64-linux."},
            {"id":"steam","name":"Steam","description":"Games.","category":"Games",
             "program":"steam","unavailable":"A dependency is unavailable."}]
        "#,
        )
        .unwrap();
        let apps = for_system(&Facts { own_catalog: Some(file.to_string_lossy().into_owned()), ..Facts::default() });
        let _ = std::fs::remove_dir_all(dir);
        let before = Choices::default();
        let packages = Choices { packages: vec!["discord".into()], ..Choices::default() };
        let programs = Choices { programs: vec!["steam".into()], ..Choices::default() };
        assert!(validate_standalone(&apps, &before, &packages).unwrap_err().contains("Discord"));
        assert!(validate_standalone(&apps, &before, &programs).unwrap_err().contains("Steam"));
        assert!(validate_standalone(&apps, &packages, &packages).is_ok());
        assert!(validate_standalone(&apps, &programs, &before).is_ok());
        // Older systems retain the embedded catalog and its schema.
        assert_eq!(for_system(&Facts::default()), own());
    }
}
