//! Small local settings file (`desktop.json` in the data dir). Missing or invalid files give defaults.

use std::{collections::HashMap, path::PathBuf};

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

/// Colour family of the light and dark themes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PaletteChoice {
    #[default]
    Catppuccin,
    /// Zinc greys with a blue accent (t3code's stock look).
    Neutral,
}

/// Tool tab of the right panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PanelTab {
    #[default]
    Context,
    Activity,
    Diff,
    Files,
    Automations,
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

/// Sidebar row height.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Density {
    Compact,
    #[default]
    Comfortable,
}

/// Which Inbox sections list a thread tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InboxMode {
    /// Only in the most urgent section it has a thread for.
    #[default]
    Urgent,
    /// In every section that has a matching thread.
    Every,
}

/// What "New thread" does in a project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NewOpens {
    /// Select the project's default thread.
    Default,
    /// Open an empty draft (a new thread on first send).
    #[default]
    Fresh,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: ThemeChoice,
    pub group: Group,
    /// Show the pinned global Orchestrator thread (opt-in; needs server support).
    pub global_thread: bool,
    pub details_open: bool,
    pub sidebar_open: bool,
    /// Base UI font size in px.
    pub ui_font_size: f32,
    pub reduce_motion: bool,
    pub show_timestamps: bool,
    pub density: Density,
    pub inbox_mode: InboxMode,
    /// By project id.
    pub new_opens: HashMap<String, NewOpens>,
    /// Harness keys (see `providers::key`) hidden from the composer.
    pub disabled_harnesses: Vec<String>,
    /// Default model per harness key; absent means the harness default.
    pub default_models: HashMap<String, String>,
    /// Remote environments (Local is implicit).
    pub environments: Vec<crate::env::EnvConfig>,
    /// Terminal drawer height in px.
    pub terminal_height: f32,
    /// Diff panel shows old and new side by side.
    pub diff_split: bool,
    pub palette: PaletteChoice,
    /// Code font family; empty is the bundled JetBrains Mono.
    pub code_font: String,
    pub panel_tab: PanelTab,
    /// Tool panel width in px (the user drags it).
    pub panel_width: f32,
    /// Tool panel fills the window up to the sidebar.
    pub panel_max: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::default(),
            group: Group::default(),
            global_thread: false,
            details_open: true,
            sidebar_open: true,
            ui_font_size: 14.,
            reduce_motion: false,
            show_timestamps: true,
            density: Density::default(),
            inbox_mode: InboxMode::default(),
            new_opens: HashMap::new(),
            disabled_harnesses: Vec::new(),
            default_models: HashMap::new(),
            environments: Vec::new(),
            // Default drawer height, header included (the user can drag it).
            terminal_height: 300.,
            diff_split: false,
            palette: PaletteChoice::default(),
            code_font: String::new(),
            panel_tab: PanelTab::default(),
            panel_width: 440.,
            panel_max: false,
        }
    }
}

impl Settings {
    pub fn new_opens(&self, project_id: &str) -> NewOpens {
        self.new_opens.get(project_id).copied().unwrap_or_default()
    }

    pub fn harness_enabled(&self, key: &str) -> bool {
        !self.disabled_harnesses.iter().any(|k| k == key)
    }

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
            let path = Self::path(dir);
            let _ = std::fs::write(&path, b);
            // Remote environments carry pairing tokens: owner-only, like `pairing.json`.
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn old_files_load_with_defaults_and_round_trip() {
        let old: Settings =
            serde_json::from_str(r#"{"theme":"mocha","group":"projects"}"#).unwrap();
        assert_eq!(old.theme, ThemeChoice::Mocha);
        assert!(old.show_timestamps && old.sidebar_open);
        let mut s = Settings::default();
        s.new_opens.insert("p".into(), NewOpens::Default);
        s.disabled_harnesses.push("opencode".into());
        let back: Settings = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        assert_eq!(back, s);
        assert_eq!(back.new_opens("p"), NewOpens::Default);
        assert_eq!(back.new_opens("q"), NewOpens::Fresh);
        assert!(!back.harness_enabled("opencode"));
    }
}
