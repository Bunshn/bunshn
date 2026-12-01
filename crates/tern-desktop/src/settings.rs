//! Small local settings file (`desktop.json` in the data dir). Missing or invalid files give defaults.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    /// Follow the OS light/dark setting.
    #[default]
    System,
    Mocha,
    Latte,
}

/// How the sidebar groups threads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Group {
    #[default]
    Inbox,
    Projects,
    Environment,
    None,
}

impl Group {
    pub const ALL: [Group; 4] = [
        Group::Inbox,
        Group::Projects,
        Group::Environment,
        Group::None,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Group::Inbox => "Inbox",
            Group::Projects => "Projects",
            Group::Environment => "Environment",
            Group::None => "None",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: ThemeChoice,
    pub group: Group,
    /// Show the pinned global Orchestrator thread (opt-in; needs server support).
    pub global_thread: bool,
    pub details_open: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::default(),
            group: Group::default(),
            global_thread: false,
            details_open: true,
        }
    }
}

impl Settings {
    fn path(dir: &std::path::Path) -> PathBuf {
        dir.join("desktop.json")
    }

    pub fn load(dir: &std::path::Path) -> Self {
        std::fs::read(Self::path(dir))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, dir: &std::path::Path) {
        let _ = std::fs::create_dir_all(dir);
        if let Ok(b) = serde_json::to_vec_pretty(self) {
            let _ = std::fs::write(Self::path(dir), b);
        }
    }
}
