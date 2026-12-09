//! Settings of this machine, in `<home>/config.yaml`. They are about the
//! machine, not about a project, so they are not in any repository.

use super::prices::Price;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Folder for handoff documents. `~` is the home directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoffs: Option<String>,
    /// Factory's own folder inside an Obsidian vault, not the vault's root.
    /// Projects with `export: obsidian` are kept in step there. `~` is the
    /// home directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    /// How many of each resource may be in use at once, across every project
    /// on this machine. A resource a module names in `locks`, such as
    /// `simulator`, or a vendor, `codex` or `claude`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pools: BTreeMap<String, u32>,
    /// The projects `factory schedule` works on, in the order they were
    /// added. That order decides who goes first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<ProjectEntry>,
    /// API prices by model name, over the engine's own: an entry here
    /// replaces the engine's price for that model, or adds one it lacks.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub prices: BTreeMap<String, Price>,
    /// `<vendor>/<started_as>` to a model name, as `glm/haiku` to
    /// `glm-5.3-flash`, over the engine's own.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub price_aliases: BTreeMap<String, String>,
    /// Other Macs that lend their simulators to this machine's full runs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remote_simulators: Vec<RemoteHost>,
    /// While set, an iPhone full run gives every flow to the Macs lent to
    /// it, and runs here as before when none is. Never written when false,
    /// so an engine from before it can still read a resumed config.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub here_paused: bool,
}

/// A Mac that lends its simulators, reached over SSH.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RemoteHost {
    /// Its name on the network, as `jae-macbook.local`.
    pub host: String,
    /// The account on it that runs the flows.
    pub user: String,
    /// At most this many of its simulators at once.
    pub slots: u32,
    /// Full runs leave it alone, without contacting it, while this is set.
    /// Remote Login on the Mac still decides whether it can be reached.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paused: bool,
}

/// One project on this machine: a checkout of its repository.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectEntry {
    /// The checkout. `~` is the home directory.
    pub dir: String,
    /// Only issues with this label are run. `today` when not given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// At most this many of its issues at once, whatever is free.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_parallel: Option<usize>,
}

impl ProjectEntry {
    pub fn label(&self) -> &str {
        self.label.as_deref().unwrap_or("today")
    }

    pub fn path(&self) -> PathBuf {
        super::providers::expand(&self.dir)
    }
}

impl Config {
    fn file(home: &Path) -> PathBuf {
        home.join("config.yaml")
    }

    /// A missing file is an empty config. A file that can't be read as one
    /// is an error: guessing a machine's limits would be worse.
    pub fn load(home: &Path) -> Result<Config> {
        let file = Config::file(home);
        match std::fs::read_to_string(&file) {
            Ok(text) if text.trim().is_empty() => Ok(Config::default()),
            Ok(text) => crate::yaml::from_str(&text).map_err(|e| anyhow::anyhow!("{}: {e}", file.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", file.display())),
        }
    }

    pub fn save(&self, home: &Path) -> Result<()> {
        std::fs::create_dir_all(home)?;
        let text = crate::yaml::to_string(self).map_err(|e| anyhow::anyhow!(e))?;
        let header = "# Settings of this machine, written by `factory capacity --write` and `factory project`.\n# pools: how many of each resource may be in use at once, across every project.\n# projects: what `factory schedule` works on, first one first.\n# prices, price_aliases: API prices in dollars per million tokens, over the engine's own.\n# remote_simulators: other Macs that lend their simulators to full runs.\n";
        std::fs::write(Config::file(home), format!("{header}{text}")).with_context(|| format!("writing {}", Config::file(home).display()))
    }

    /// The vault folder with `~` expanded, when one is set.
    pub fn vault_dir(&self) -> Option<PathBuf> {
        self.vault.as_deref().map(super::providers::expand)
    }

    /// The size of the pool for a resource a module locks. One, unless this
    /// machine's config says more: one at a time is always safe.
    pub fn pool(&self, name: &str) -> u32 {
        self.pools.get(name).copied().unwrap_or(1).max(1)
    }

    /// The cap on calls to a vendor at once. None, unless the config sets one.
    pub fn vendor_pool(&self, vendor: &str) -> Option<u32> {
        self.pools.get(vendor).copied().map(|size| size.max(1))
    }

    /// Adds a project, or replaces the entry for the same folder. Returns
    /// whether it was new.
    pub fn add_project(&mut self, entry: ProjectEntry) -> bool {
        let path = entry.path();
        match self.projects.iter_mut().find(|known| known.path() == path) {
            Some(known) => {
                *known = entry;
                false
            }
            None => {
                self.projects.push(entry);
                true
            }
        }
    }

    /// Removes the project in this folder. Returns whether there was one.
    pub fn remove_project(&mut self, dir: &Path) -> bool {
        let before = self.projects.len();
        self.projects.retain(|known| known.path() != dir);
        self.projects.len() != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_vault_is_read_expanded_and_not_written_when_absent() {
        let home = std::env::temp_dir().join(format!("factory-config-vault-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        Config::default().save(&home).unwrap();
        assert!(!std::fs::read_to_string(home.join("config.yaml")).unwrap().contains("vault"));
        let config = Config { vault: Some("~/Notes/Factory".into()), ..Config::default() };
        config.save(&home).unwrap();
        let loaded = Config::load(&home).unwrap();
        assert_eq!(loaded.vault.as_deref(), Some("~/Notes/Factory"));
        assert_eq!(loaded.vault_dir(), Some(std::path::PathBuf::from(std::env::var("HOME").unwrap()).join("Notes/Factory")));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn pools_default_to_one_and_survive_a_round_trip() {
        let home = std::env::temp_dir().join(format!("factory-config-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        // No file: one simulator at a time, and no cap on a vendor.
        let empty = Config::load(&home).unwrap();
        assert_eq!((empty.pool("simulator"), empty.vendor_pool("codex")), (1, None));

        let mut config = Config { handoffs: Some("~/Notes/Handoffs".into()), ..Config::default() };
        // Projects keep the order they were added in. Adding one again changes it in place.
        assert!(config.add_project(ProjectEntry { dir: "/code/a".into(), label: None, max_parallel: None }));
        assert!(config.add_project(ProjectEntry { dir: "/code/b".into(), label: Some("now".into()), max_parallel: Some(1) }));
        assert!(!config.add_project(ProjectEntry { dir: "/code/a".into(), label: None, max_parallel: Some(2) }));
        assert_eq!(config.projects.iter().map(|p| (p.dir.as_str(), p.label(), p.max_parallel)).collect::<Vec<_>>(), [("/code/a", "today", Some(2)), ("/code/b", "now", Some(1))]);
        assert!(config.remove_project(Path::new("/code/b")) && !config.remove_project(Path::new("/code/b")));
        config.pools.insert("simulator".into(), 3);
        config.pools.insert("codex".into(), 2);
        config.pools.insert("broken".into(), 0);
        config.save(&home).unwrap();
        let read = Config::load(&home).unwrap();
        assert_eq!(read, config);
        assert_eq!((read.pool("simulator"), read.vendor_pool("codex"), read.vendor_pool("claude")), (3, Some(2), None));
        // A size of zero would stop everything, so it counts as one.
        assert_eq!(read.pool("broken"), 1);
        assert!(std::fs::read_to_string(home.join("config.yaml")).unwrap().starts_with("# Settings of this machine"));

        // A file that is not a config is an error, not a silent default.
        std::fs::write(home.join("config.yaml"), "pools: [1, 2]\n").unwrap();
        assert!(Config::load(&home).is_err());
        std::fs::write(home.join("config.yaml"), "pool:\n  simulator: 3\n").unwrap();
        assert!(Config::load(&home).unwrap_err().to_string().contains("unknown field"));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn here_paused_round_trips_and_is_not_written_when_false() {
        let home = std::env::temp_dir().join(format!("factory-config-here-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("config.yaml"), "here_paused: true\nremote_simulators:\n  - { host: m, user: r, slots: 3 }\n").unwrap();
        let mut config = Config::load(&home).unwrap();
        assert!(config.here_paused);
        config.save(&home).unwrap();
        assert!(Config::load(&home).unwrap().here_paused);
        config.here_paused = false;
        config.save(&home).unwrap();
        assert!(!std::fs::read_to_string(home.join("config.yaml")).unwrap().lines().any(|line| line.starts_with("here_paused")));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_config_with_remote_simulators_round_trips() {
        let home = std::env::temp_dir().join(format!("factory-config-remote-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("config.yaml"), "remote_simulators:\n  - { host: jae-macbook.local, user: factory-runner, slots: 3 }\n").unwrap();
        let config = Config::load(&home).unwrap();
        assert_eq!(config.remote_simulators, [RemoteHost { host: "jae-macbook.local".into(), user: "factory-runner".into(), slots: 3, paused: false }]);
        config.save(&home).unwrap();
        assert_eq!(Config::load(&home).unwrap(), config);

        // A config without it still loads, and one without it writes none.
        std::fs::write(home.join("config.yaml"), "pools:\n  simulator: 3\n").unwrap();
        let config = Config::load(&home).unwrap();
        assert!(config.remote_simulators.is_empty());
        config.save(&home).unwrap();
        assert!(!std::fs::read_to_string(home.join("config.yaml")).unwrap().lines().any(|line| line.starts_with("remote_simulators")));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn prices_in_the_config_override_and_add() {
        use crate::engine::prices::Prices;
        let home = std::env::temp_dir().join(format!("factory-config-prices-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            home.join("config.yaml"),
            "prices:\n  glm-5.3: {input: 1, cached: 0.5, output: 2}\n  my-model: {input: 3.0, cached: 0.3, output: 9.0}\nprice_aliases:\n  glm/haiku: my-model\n  codex/fast: glm-5.3\n",
        )
        .unwrap();
        let config = Config::load(&home).unwrap();
        let ours = Price { input: 1.0, cached: 0.5, output: 2.0 };
        let mine = Price { input: 3.0, cached: 0.3, output: 9.0 };
        assert_eq!((config.prices.get("glm-5.3"), config.price_aliases.get("glm/haiku").map(String::as_str)), (Some(&ours), Some("my-model")));

        let prices = Prices::with_config(&config);
        // An entry replaces the engine's price for the same model, and adds
        // a model the engine doesn't know.
        assert_eq!(prices.for_call("glm", None, Some("glm-5.3")), Some(ours));
        assert_eq!(prices.for_call("other", Some("my-model"), None), Some(mine));
        // So does an alias.
        assert_eq!(prices.for_call("glm", Some("haiku"), None), Some(mine));
        assert_eq!(prices.for_call("codex", Some("fast"), None), Some(ours));
        // What the config leaves alone keeps the engine's price.
        assert_eq!(prices.for_call("claude", Some("opus"), None), Prices::defaults().for_call("claude", Some("opus"), None));

        // They survive a round trip, and a config without them writes neither.
        config.save(&home).unwrap();
        assert_eq!(Config::load(&home).unwrap(), config);
        Config::default().save(&home).unwrap();
        assert!(!std::fs::read_to_string(home.join("config.yaml")).unwrap().lines().any(|line| line.starts_with("price")));

        // A misspelled price is an error, not a price of nothing.
        std::fs::write(home.join("config.yaml"), "prices:\n  glm-5.3: {input: 1, cahced: 0.5, output: 2}\n").unwrap();
        assert!(Config::load(&home).unwrap_err().to_string().contains("unknown field"));
        let _ = std::fs::remove_dir_all(&home);
    }
}
