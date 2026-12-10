//! Where the user's files live.
//!
//! Resolution order for each value: environment variable, then the config
//! file (`MIX_CONFIG`, else `./mix.toml`), then the default. Existing
//! `./victory.toml` files still load if `./mix.toml` is absent.
//! See `mix.example.toml` at the repository root.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::policy::ensure_outside_repo;

#[derive(Debug, Default, Clone)]
pub struct Config {
    /// The user's dump of Grand Theft Auto VI.
    pub game_dir: Option<PathBuf>,
    /// Root for all derived data. Always outside the repository.
    pub cache_dir: PathBuf,
    /// What titles write and must keep (persistent local storage). Never
    /// inside the cache, which may be deleted at any time.
    pub data_dir: PathBuf,
    /// Other titles used to exercise platform-level code.
    pub test_titles: Vec<PathBuf>,
    /// The user's copy of AMD FidelityFX for PC (the folder with its
    /// upscaler DLL), which replaces a title's console build.
    pub fidelityfx_dir: Option<PathBuf>,
    /// `[input]`: the key layout, the mouse and per-key overrides.
    pub input: Input,
    /// The config file that was read, if any.
    pub source: Option<PathBuf>,
}

/// `[input]`: the keys and the mouse, over the pad the title reads
/// (`docs/macos.md`, "Controls").
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Input {
    /// `pc`: W A S D, the mouse, the default table. `console`: the keys from
    /// before keyboard and mouse support.
    pub layout: Layout,
    /// `raw`: raw input (`WM_INPUT`). `cursor`: the pointer's distance from
    /// the window's centre, recentred after each read.
    pub mouse: Mouse,
    /// 1.0 is full stick deflection from 60 px of motion between two polls.
    pub mouse_sensitivity: f32,
    /// Lifts any non-zero mouse deflection past the title's own stick dead
    /// zone (Rockstar titles use about 0.15 to 0.22).
    pub mouse_deadzone: f32,
    /// The key that flips the layer at once and sends nothing (`` ` ``, under
    /// Esc, by default), to resync after a cutscene. It is in no table, so it
    /// is named here.
    pub resync: String,
    /// The key that flips the layer when it comes up (`` ` ``'s other half), for
    /// anyone who wants the layer to follow one key instead of pressing
    /// `resync` in a car. Off by default: on foot the key is `F`, an
    /// interaction far more common than a car, and a wrong layer there makes
    /// `W` fire a weapon instead of walking.
    pub enter_or_leave: Option<String>,
    /// One line per key: `"W" = "LeftStickUp"`, `"drive.W" = "RightTrigger"`.
    pub keys: BTreeMap<String, String>,
}

impl Default for Input {
    fn default() -> Self {
        Input {
            layout: Layout::Pc,
            mouse: Mouse::Raw,
            mouse_sensitivity: 1.0,
            mouse_deadzone: 0.15,
            resync: "Backquote".to_owned(),
            enter_or_leave: None,
            keys: BTreeMap::new(),
        }
    }
}

/// The key layout `[input] layout`: the table the keys fold through.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Layout {
    /// W A S D, the mouse for looking, the plan's tables.
    #[default]
    Pc,
    /// The keys keyboard play had before: I J K L for the right stick, no
    /// mouse.
    Console,
}

/// How the mouse is read, `[input] mouse`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mouse {
    /// Raw input, which Wine may not deliver.
    #[default]
    Raw,
    /// The pointer's offset from the window's centre, recentred each poll.
    Cursor,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileConfig {
    #[serde(default)]
    paths: FilePaths,
    #[serde(default)]
    input: Input,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FilePaths {
    game_dir: Option<PathBuf>,
    cache_dir: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    #[serde(default)]
    test_titles: Vec<PathBuf>,
    fidelityfx_dir: Option<PathBuf>,
}

impl Config {
    /// Loads configuration from the environment and the config file.
    pub fn load() -> Result<Self> {
        let explicit = explicit_config_path(|k| std::env::var_os(k));
        let path = explicit
            .clone()
            .unwrap_or_else(|| prefer_existing(PathBuf::from("mix.toml"), PathBuf::from("victory.toml")));
        let file = if path.is_file() {
            let text = std::fs::read_to_string(&path)
                .with_context(|| format!("reading {}", path.display()))?;
            Some((path, text))
        } else if let Some(p) = explicit {
            anyhow::bail!(
                "MIX_CONFIG points at {}, which does not exist",
                p.display()
            );
        } else {
            None
        };
        let (source, parsed) = match file {
            Some((path, text)) => {
                let parsed: FileConfig =
                    toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
                (Some(path), parsed)
            }
            None => (None, FileConfig::default()),
        };
        Self::resolve(parsed, source, |k| std::env::var_os(k))
    }

    fn resolve(
        file: FileConfig,
        source: Option<PathBuf>,
        env: impl Fn(&str) -> Option<std::ffi::OsString>,
    ) -> Result<Self> {
        let FileConfig { paths: file, input } = file;
        let env_path = |k: &str| env(k).filter(|v| !v.is_empty()).map(PathBuf::from);
        let test_titles = match env("MIX_TEST_TITLES") {
            Some(v) if !v.is_empty() => std::env::split_paths(&v)
                .filter(|p| !p.as_os_str().is_empty())
                .collect(),
            _ => file.test_titles,
        };
        let cache_dir = env_path("MIX_CACHE_DIR")
            .or(file.cache_dir)
            .map_or_else(|| default_dir("cache"), Ok)?;
        let data_dir = env_path("MIX_DATA_DIR")
            .or(file.data_dir)
            .map_or_else(|| default_dir("data"), Ok)?;
        Ok(Config {
            game_dir: env_path("MIX_GAME_DIR").or(file.game_dir),
            cache_dir,
            data_dir,
            test_titles,
            fidelityfx_dir: env_path("MIX_FIDELITYFX_DIR").or(file.fidelityfx_dir),
            input: Input {
                mouse_sensitivity: sensitivity_from_env(&env, input.mouse_sensitivity),
                ..input
            },
            source,
        })
    }

    /// Returns `<cache>/<sub>`, creating it, after checking the asset policy.
    pub fn cache_subdir(&self, sub: &str) -> Result<PathBuf> {
        subdir(&self.cache_dir, sub)
    }

    /// Translated shaders can have a separate cache while the launcher
    /// prepares a fresh Metal build.
    pub fn shader_cache_dir(&self) -> Result<PathBuf> {
        match std::env::var_os("MIX_SHADER_CACHE_DIR").filter(|path| !path.is_empty()) {
            Some(path) => subdir(Path::new(&path), ""),
            None => self.cache_subdir("shaders"),
        }
    }

    /// Returns `<data>/<sub>`, creating it, after checking the asset policy.
    pub fn data_subdir(&self, sub: &str) -> Result<PathBuf> {
        subdir(&self.data_dir, sub)
    }
}

/// The config file explicitly named by the environment, if any. An empty
/// `MIX_CONFIG` means unset, like the other path variables.
fn explicit_config_path(env: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    env("MIX_CONFIG")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// `MIX_MOUSE_SENSITIVITY` over the file's number, for tuning from a
/// launcher. The layout has no variable of its own, so a mistyped one cannot
/// cost the keys.
fn sensitivity_from_env(env: impl Fn(&str) -> Option<std::ffi::OsString>, file: f32) -> f32 {
    let set = env("MIX_MOUSE_SENSITIVITY").filter(|v| !v.is_empty());
    let Some(value) = set.as_deref().and_then(|v| v.to_str()) else {
        return file;
    };
    match value.trim().parse::<f32>() {
        Ok(sensitivity) if (0.05..=10.0).contains(&sensitivity) => sensitivity,
        _ => {
            tracing::warn!(
                value,
                "MIX_MOUSE_SENSITIVITY wants a number from 0.05 to 10; the file's stays"
            );
            file
        }
    }
}

fn subdir(root: &Path, sub: &str) -> Result<PathBuf> {
    let dir = root.join(sub);
    ensure_outside_repo(&dir)?;
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    Ok(dir)
}

/// `%LOCALAPPDATA%/mix/<name>` (elsewhere the XDG or home cache).
fn default_dir(name: &str) -> Result<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("XDG_CACHE_HOME"))
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .context("cannot determine a user directory; set MIX_CACHE_DIR and MIX_DATA_DIR")?;
    Ok(prefer_existing(base.join("mix").join(name), base.join("victory").join(name)))
}

fn prefer_existing(current: PathBuf, legacy: PathBuf) -> PathBuf {
    if !current.exists() && legacy.exists() {
        legacy
    } else {
        current
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    #[test]
    fn environment_overrides_file() {
        let file = FileConfig {
            paths: FilePaths {
                game_dir: Some("from-file".into()),
                cache_dir: Some("cache-from-file".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        let env = |k: &str| (k == "MIX_GAME_DIR").then(|| OsString::from("from-env"));
        let cfg = Config::resolve(file, None, env).unwrap();
        assert_eq!(cfg.game_dir.unwrap(), PathBuf::from("from-env"));
        assert_eq!(cfg.cache_dir, PathBuf::from("cache-from-file"));
    }

    #[test]
    fn empty_env_values_are_ignored() {
        let file = FileConfig {
            paths: FilePaths {
                game_dir: Some("from-file".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        let env = |k: &str| (k == "MIX_GAME_DIR").then(OsString::new);
        let cfg = Config::resolve(file, None, env).unwrap();
        assert_eq!(cfg.game_dir.unwrap(), PathBuf::from("from-file"));
    }

    #[test]
    fn empty_test_titles_env_is_ignored() {
        let file = FileConfig {
            paths: FilePaths {
                test_titles: vec!["from-file".into()],
                ..Default::default()
            },
            ..Default::default()
        };
        let env = |k: &str| (k == "MIX_TEST_TITLES").then(OsString::new);
        let cfg = Config::resolve(file, None, env).unwrap();
        assert_eq!(cfg.test_titles, vec![PathBuf::from("from-file")]);
    }

    #[test]
    fn test_titles_env_splits_paths() {
        let value = std::env::join_paths(["first", "second"]).unwrap();
        let file = FileConfig::default();
        let env = |k: &str| (k == "MIX_TEST_TITLES").then(|| value.clone());
        let cfg = Config::resolve(file, None, env).unwrap();
        assert_eq!(
            cfg.test_titles,
            vec![PathBuf::from("first"), PathBuf::from("second")]
        );
    }

    #[test]
    fn empty_config_env_is_ignored() {
        let empty = |k: &str| (k == "MIX_CONFIG").then(OsString::new);
        assert_eq!(explicit_config_path(empty), None);
        let set = |k: &str| (k == "MIX_CONFIG").then(|| OsString::from("custom.toml"));
        assert_eq!(
            explicit_config_path(set),
            Some(PathBuf::from("custom.toml"))
        );
    }

    #[test]
    fn example_config_parses() {
        let text = include_str!("../../../mix.example.toml");
        let parsed: FileConfig = toml::from_str(text).unwrap();
        assert!(parsed.paths.game_dir.is_some());
    }

    #[test]
    fn existing_legacy_path_is_used_until_the_mix_path_exists() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("mix");
        let legacy = root.path().join("victory");
        assert_eq!(prefer_existing(current.clone(), legacy.clone()), current);
        std::fs::create_dir(&legacy).unwrap();
        assert_eq!(prefer_existing(current.clone(), legacy.clone()), legacy);
        std::fs::create_dir(&current).unwrap();
        assert_eq!(prefer_existing(current.clone(), legacy), current);
    }

    /// No `[input]` at all: the tables the plan accepted.
    #[test]
    fn input_defaults_are_the_pc_layout() {
        let parsed: FileConfig = toml::from_str("[paths]\n").unwrap();
        let cfg = Config::resolve(parsed, None, |_| None).unwrap();
        assert_eq!(cfg.input.layout, Layout::Pc);
        assert_eq!(cfg.input.mouse, Mouse::Raw);
        assert_eq!(cfg.input.mouse_sensitivity, 1.0);
        assert_eq!(cfg.input.mouse_deadzone, 0.15);
        assert_eq!(cfg.input.resync, "Backquote");
        assert_eq!(cfg.input.enter_or_leave, None);
        assert!(cfg.input.keys.is_empty());
    }

    #[test]
    fn the_input_section_is_read_whole() {
        let text = r"
            [input]
            layout = 'console'
            mouse = 'cursor'
            mouse_sensitivity = 2.5
            mouse_deadzone = 0.2
            resync = 'Z'
            enter_or_leave = 'F'

            [input.keys]
            'W' = 'RightStickUp'
            'drive.W' = 'RightTrigger'
        ";
        let parsed: FileConfig = toml::from_str(text).unwrap();
        let cfg = Config::resolve(parsed, None, |_| None).unwrap();
        assert_eq!(cfg.input.layout, Layout::Console);
        assert_eq!(cfg.input.mouse, Mouse::Cursor);
        assert_eq!(cfg.input.mouse_sensitivity, 2.5);
        assert_eq!(cfg.input.mouse_deadzone, 0.2);
        assert_eq!(cfg.input.resync, "Z");
        assert_eq!(cfg.input.enter_or_leave.as_deref(), Some("F"));
        assert_eq!(cfg.input.keys["W"], "RightStickUp");
        assert_eq!(cfg.input.keys["drive.W"], "RightTrigger");
    }

    /// A misspelled field or value is refused, not silently the default.
    #[test]
    fn an_unknown_input_field_or_value_still_fails() {
        for text in [
            "[input]\nmouse_dead_zone = 0.2\n",
            "[input]\nlayout = 'gamepad'\n",
            "[input]\nmouse = 'tablet'\n",
        ] {
            assert!(
                toml::from_str::<FileConfig>(text).is_err(),
                "accepted {text:?}"
            );
        }
    }

    #[test]
    fn the_sensitivity_variable_overrides_the_file() {
        let env = |k: &str| (k == "MIX_MOUSE_SENSITIVITY").then(|| OsString::from(" 3.5 "));
        let file = FileConfig {
            input: Input {
                mouse_sensitivity: 0.5,
                ..Default::default()
            },
            ..Default::default()
        };
        let cfg = Config::resolve(file, None, env).unwrap();
        assert_eq!(cfg.input.mouse_sensitivity, 3.5);
        // Nonsense in the variable leaves the file's number.
        let bad = |k: &str| (k == "MIX_MOUSE_SENSITIVITY").then(|| OsString::from("fast"));
        let file = FileConfig {
            input: Input {
                mouse_sensitivity: 0.5,
                ..Default::default()
            },
            ..Default::default()
        };
        let cfg = Config::resolve(file, None, bad).unwrap();
        assert_eq!(cfg.input.mouse_sensitivity, 0.5);
    }

    #[test]
    fn cache_inside_repo_is_refused() {
        let inside = Path::new(env!("CARGO_MANIFEST_DIR")).join("cache");
        let cfg = Config {
            cache_dir: inside,
            ..Default::default()
        };
        assert!(cfg.cache_subdir("x").is_err());
    }

    #[test]
    fn data_inside_repo_is_refused() {
        let inside = Path::new(env!("CARGO_MANIFEST_DIR")).join("data");
        let cfg = Config {
            data_dir: inside,
            ..Default::default()
        };
        assert!(cfg.data_subdir("x").is_err());
    }
}
