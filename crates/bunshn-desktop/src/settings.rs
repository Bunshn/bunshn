//! Small local settings file (`desktop.json` in the data dir). What is missing or invalid
//! gets its default; a file that cannot be read is never saved over.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
};

use bunshn_client::turn::Detail;
use bunshn_client::words::{REWRITE_CLEAN, REWRITE_CONCISE, REWRITE_PROMPT};
use bunshn_protocol::ProjectId;
use serde::{Deserialize, Serialize};

use crate::place::Places;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    /// Follow the OS light/dark setting.
    #[default]
    System,
    Mocha,
    Latte,
}

/// Line spacing of chat messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LineHeight {
    Compact,
    #[default]
    Normal,
    Relaxed,
}

impl LineHeight {
    pub const ALL: [LineHeight; 3] = [Self::Compact, Self::Normal, Self::Relaxed];

    /// Line height as a multiple of the font size.
    pub fn factor(self) -> f32 {
        match self {
            Self::Compact => 1.35,
            Self::Normal => 1.6,
            Self::Relaxed => 1.85,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Compact => "Compact",
            Self::Normal => "Normal",
            Self::Relaxed => "Relaxed",
        }
    }
}

/// Font of Mermaid diagrams in chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiagramFont {
    #[default]
    Ui,
    Code,
}

/// Colour family of the light and dark themes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PaletteChoice {
    Catppuccin,
    /// Neutral greys ("neutral" in files from before 0.4).
    #[serde(alias = "neutral")]
    Sumi,
    /// Indigo ink.
    #[default]
    Ai,
}

impl PaletteChoice {
    pub const ALL: [PaletteChoice; 3] = [
        PaletteChoice::Ai,
        PaletteChoice::Sumi,
        PaletteChoice::Catppuccin,
    ];

    pub fn label(self) -> &'static str {
        match self {
            PaletteChoice::Catppuccin => "Catppuccin",
            PaletteChoice::Sumi => "Sumi",
            PaletteChoice::Ai => "Ai",
        }
    }
}

/// Where a thread's sub-threads show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SubThreads {
    /// Always listed under their parent.
    Nested,
    /// Listed only under the thread that is open; other parents show a count.
    #[default]
    Folded,
    /// Never in the sidebar: tabs above the parent's chat.
    Tabs,
    /// Never in the sidebar: only the cards in the parent's chat.
    Chat,
}

impl SubThreads {
    pub const ALL: [SubThreads; 4] = [
        SubThreads::Folded,
        SubThreads::Nested,
        SubThreads::Tabs,
        SubThreads::Chat,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SubThreads::Nested => "Always nested",
            SubThreads::Folded => "Folded",
            SubThreads::Tabs => "Tabs in the chat",
            SubThreads::Chat => "Chat only",
        }
    }
}

/// What each tab of the right panel's strip shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TabLabels {
    /// Icon and name; a narrow panel names only the open tab.
    #[default]
    Both,
    Icons,
    Text,
}

impl TabLabels {
    pub const ALL: [TabLabels; 3] = [TabLabels::Both, TabLabels::Icons, TabLabels::Text];

    pub fn label(self) -> &'static str {
        match self {
            TabLabels::Both => "Icon and text",
            TabLabels::Icons => "Icon only",
            TabLabels::Text => "Text only",
        }
    }
}

/// Tool tab of the right panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PanelTab {
    /// The chat's side panel (`side.rs`), which was the Session tab.
    #[serde(rename = "context")]
    Side,
    Activity,
    #[default]
    Diff,
    Files,
    Automations,
    Preview,
    /// No tab any more, only in files from before: `place.rs` makes it Files, by name.
    Code,
    /// A sub-thread's chat beside its parent; shown only while one is picked.
    Thread,
    Scratch,
    /// What an agent that took over got; shown only while one is picked.
    Handoff,
    /// The end of a check's log; the same.
    Log,
    /// An older version does not know the word: `place.rs` keeps it out of what that reads.
    Terminal,
}

/// How the Scratchpad tab shows a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScratchView {
    #[default]
    Page,
    Source,
    Both,
}

/// How the sidebar groups threads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Group {
    /// By state: what needs the user, what is finished, what works.
    #[default]
    Inbox,
    Projects,
    Environment,
    /// A flat list by recency.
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
            Group::Environment => "Computer",
            Group::None => "None",
        }
    }
}

/// Sidebar row height.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Density {
    /// One line per thread.
    #[default]
    Compact,
    /// A second line with project, branch and PR.
    Comfortable,
}

/// The one setting about notifications in files of older versions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OldNotifications {
    All,
    NeedsYou,
    Off,
}

/// Chat column width.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatWidth {
    #[default]
    Fixed,
    Wider,
    Full,
}

impl ChatWidth {
    /// Widest the chat column (timeline and composer) gets, in px.
    pub fn max(self) -> f32 {
        match self {
            ChatWidth::Fixed => crate::theme::layout::CHAT_MAX,
            ChatWidth::Wider => crate::theme::layout::CHAT_WIDE,
            ChatWidth::Full => f32::INFINITY,
        }
    }
}

/// How much of a turn is open by itself, as it is saved ([`Detail`] says what each means). The
/// aliases load what earlier versions saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatDetail {
    #[serde(alias = "full", alias = "little")]
    ShowAll,
    #[default]
    #[serde(alias = "hidesuccessful", alias = "failed")]
    Summarised,
    #[serde(alias = "hideall")]
    Minimal,
}

impl ChatDetail {
    pub const ALL: [ChatDetail; 3] = [Self::ShowAll, Self::Summarised, Self::Minimal];

    /// For a file that does not say: when it was written the chat showed everything.
    fn unsaid() -> Self {
        Self::ShowAll
    }
}

impl From<ChatDetail> for Detail {
    fn from(d: ChatDetail) -> Self {
        match d {
            ChatDetail::ShowAll => Self::ShowAll,
            ChatDetail::Summarised => Self::Summarised,
            ChatDetail::Minimal => Self::Minimal,
        }
    }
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

/// What happens to a transcript before it reaches the composer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DictationMode {
    /// The transcript as heard.
    #[default]
    Verbatim,
    Clean,
    Prompt,
    Concise,
    Custom,
}

impl DictationMode {
    pub const ALL: [DictationMode; 5] = [
        DictationMode::Verbatim,
        DictationMode::Clean,
        DictationMode::Prompt,
        DictationMode::Concise,
        DictationMode::Custom,
    ];

    pub fn label(self) -> &'static str {
        match self {
            DictationMode::Verbatim => "Off",
            DictationMode::Clean => "Clean up",
            DictationMode::Prompt => "Agent prompt",
            DictationMode::Concise => "Concise",
            DictationMode::Custom => "Custom",
        }
    }

    pub fn describe(self) -> &'static str {
        match self {
            DictationMode::Verbatim => "The transcript as heard, no rewrite.",
            DictationMode::Clean => "Drop fillers and false starts, fix punctuation.",
            DictationMode::Prompt => "Restructure into a clear instruction for an agent.",
            DictationMode::Concise => "Shorten while keeping the meaning.",
            DictationMode::Custom => "Rewrite with your own instruction.",
        }
    }

    /// The rewrite instruction; `None` keeps the transcript as is.
    pub fn instruction(self, custom: &str) -> Option<String> {
        Some(match self {
            DictationMode::Verbatim => return None,
            DictationMode::Clean => REWRITE_CLEAN.to_owned(),
            DictationMode::Prompt => REWRITE_PROMPT.to_owned(),
            DictationMode::Concise => REWRITE_CONCISE.to_owned(),
            DictationMode::Custom if custom.trim().is_empty() => return None,
            DictationMode::Custom => custom.trim().to_owned(),
        })
    }
}

/// Dictation mode and the harness call that rewrites the transcript.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DictationSettings {
    pub mode: DictationMode,
    /// Instruction of the Custom mode.
    pub custom: String,
    pub provider: bunshn_protocol::Provider,
    /// `None` is the harness default.
    pub model: Option<String>,
    /// `None` is the harness default.
    pub effort: Option<bunshn_protocol::Effort>,
}

impl Default for DictationSettings {
    fn default() -> Self {
        Self {
            mode: DictationMode::default(),
            custom: String::new(),
            provider: bunshn_protocol::Provider::ClaudeCode,
            model: Some("haiku".to_owned()),
            effort: Some(bunshn_protocol::Effort::Low),
        }
    }
}

/// Reading replies aloud (`aloud.rs`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AloudSettings {
    /// The id of a Kokoro voice.
    pub voice: String,
    pub speed: f32,
    /// Each new reply of the open thread.
    pub every: bool,
}

impl Default for AloudSettings {
    fn default() -> Self {
        Self {
            voice: bunshn_client::aloud::VOICE.to_owned(),
            speed: 1.,
            every: false,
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
    /// The tool panel: what is open, and where.
    #[serde(flatten)]
    pub places: Places,
    /// The chat's side panel is open, in the chat's margin or as a tool.
    pub side_open: bool,
    pub sidebar_open: bool,
    /// Base UI font size in px.
    pub ui_font_size: f32,
    pub reduce_motion: bool,
    pub show_timestamps: bool,
    /// Enter steers a running turn, and Ctrl+Enter queues; else the other way round.
    #[serde(default)]
    pub steer_by_default: bool,
    pub density: Density,
    pub inbox_mode: InboxMode,
    /// By project id.
    pub new_opens: HashMap<String, NewOpens>,
    /// Requests of these projects' threads show in no thread above them but the direct parent.
    pub quiet_projects: HashSet<ProjectId>,
    /// The projects as the user put them; those not in it come last.
    pub project_order: Vec<ProjectId>,
    /// Folded in the sidebar.
    pub collapsed_projects: HashSet<ProjectId>,
    /// Projects on several computers that the user put together as one ("Link to another
    /// computer…").
    pub joined: Vec<Vec<ProjectId>>,
    /// Projects the user took apart ("Unlink"): a matching remote no longer joins them.
    pub apart: HashSet<ProjectId>,
    /// Projects whose "Also on <computer>?" the user dismissed: never offered again.
    pub no_offer: HashSet<ProjectId>,
    /// What each other computer had, to list its projects while it is off.
    pub seen: Vec<crate::facts::SeenComputer>,
    /// Links the user made or took apart that no computer has confirmed yet.
    pub waiting: Vec<crate::links::Waiting>,
    /// In each joined entry, the project something was last sent to.
    pub last_used: Vec<ProjectId>,
    /// Harness keys (see `providers::key`) hidden from the composer.
    pub disabled_harnesses: Vec<String>,
    /// Default model per harness key; absent means the harness default.
    pub default_models: HashMap<String, String>,
    /// Default effort per harness key, for new threads.
    pub default_efforts: HashMap<String, bunshn_protocol::Effort>,
    /// Harness keys whose own extra mode new threads start with.
    pub default_extras: HashSet<String>,
    /// The unsent new threads whose extra switch is on; for any other it is off.
    pub draft_extras: Vec<bunshn_protocol::MessageTo>,
    /// The panels of the Threads tab, of the chats used last.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) thread_panels: Vec<crate::panes::Saved>,
    /// Remote environments (Local is implicit).
    pub environments: Vec<crate::env::EnvConfig>,
    /// Terminal drawer height in px.
    pub terminal_height: f32,
    /// Diff panel shows old and new side by side.
    pub diff_split: bool,
    /// Long lines wrap in the Files and Diff tabs.
    pub wrap_code: bool,
    /// Kinds of markup files that open as source in the Files tab (`files::Markup::key`).
    pub markup_source: Vec<String>,
    pub scratch_view: ScratchView,
    pub palette: PaletteChoice,
    /// Code font family; empty is the bundled JetBrains Mono.
    pub code_font: String,
    /// Syntax theme name from `theme::SYNTAX_THEMES`; empty matches the palette.
    pub syntax_theme: String,
    /// Tool panel width in px (the user drags it).
    pub panel_width: f32,
    /// Tool panel fills the window up to the sidebar.
    pub panel_max: bool,
    pub dictation: DictationSettings,
    pub aloud: AloudSettings,
    pub chat_width: ChatWidth,
    #[serde(default = "ChatDetail::unsaid")]
    pub chat_detail: ChatDetail,
    /// The window's close button hides it to the tray (or minimises it, on a Linux without one)
    /// rather than quitting.
    pub close_to_tray: bool,
    /// UI and chat font family; empty is the bundled Inter.
    pub ui_font: String,
    pub diagram_font: DiagramFont,
    /// Chat font family; empty follows the UI font.
    pub chat_font: String,
    pub chat_font_size: f32,
    pub chat_line_height: LineHeight,
    /// Font of agent replies; empty is the bundled Noto Serif.
    pub reply_font: String,
    /// Code blocks and tool output in chat, px.
    pub code_block_size: f32,
    /// Window zoom factor (Ctrl +/-), 1.0 is 100%.
    pub zoom: f32,
    /// The user's own shortcuts (`keymap.rs`).
    pub keys: crate::keymap::Keys,
    /// Settled threads are archived after this many days; 0 is never.
    pub auto_archive_days: u32,
    /// The Files tab's tree sits right of the file viewer.
    pub files_tree_right: bool,
    /// The list in Files is of names, not of files.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub files_by_name: bool,
    pub notify: crate::notify::Notify,
    /// Read once: [`Settings::load`] makes `notify` of it.
    #[serde(skip_serializing)]
    pub notifications: Option<OldNotifications>,
    /// The server this desktop starts listens on every network, not just this computer.
    pub listen_public: bool,
    pub sub_threads: SubThreads,
    /// Context tab cards flipped from their default (open or closed), by key.
    pub cards_flipped: Vec<String>,
    pub tab_labels: TabLabels,
    /// Activity tab: leave sub-threads out of a thread's totals.
    pub activity_alone: bool,
    /// Removing a worktree also deletes its branch, unless unticked in the dialog.
    pub delete_branch: bool,
    /// Look for new versions and download them (`updater.rs`).
    pub auto_update: bool,
    /// The user's own program for "Open in": its path, then words with `{file}` and `{line}`.
    pub own_editor: String,
    /// The name of the editor used last.
    pub last_editor: String,
    /// The user was told that agents share notes.
    pub memory_told: bool,
    /// Settings from before the new layout: one line says that things have moved, until answered.
    pub say_moved: bool,
    /// Where each window was, by its name (`windows.rs`).
    pub windows: crate::window_place::Places,
    /// [`SETTINGS_VERSION`] of the build that wrote the file; 0 in files from before it.
    #[serde(default)]
    pub version: u32,
    /// This load reset the look settings (see [`Settings::load`]); shown once, never saved.
    #[serde(skip)]
    pub look_reset: bool,
    /// Why the file could not be read, though it is there. It is then never saved over: it may
    /// hold pairing tokens.
    #[serde(skip)]
    pub unread: Option<String>,
    /// There was no settings file, and no arrangement of the tools yet: they start as on the
    /// device used last, once a server knows of one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub new_device: bool,
}

/// Bumped when a release must change saved settings; `Settings::load` migrates older files.
/// 1: the calm UI (Ai, flat sidebar, one-line rows). 2: the Inbox instead of the flat list.
/// 3: the new layout, with the chat's side panel instead of the Session tab.
pub const SETTINGS_VERSION: u32 = 3;
/// There once this data folder's settings were saved by a build that has made the move from the
/// plain list.
const LIST_MOVED: &str = "desktop.list-moved";
/// The same for the new layout: an older build drops `say_moved`, and is not to bring it back.
const LAYOUT_MOVED: &str = "desktop.layout-moved";

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::default(),
            group: Group::default(),
            global_thread: false,
            places: Places::default(),
            side_open: false,
            sidebar_open: true,
            ui_font_size: 14.,
            reduce_motion: false,
            show_timestamps: true,
            steer_by_default: false,
            density: Density::default(),
            inbox_mode: InboxMode::default(),
            new_opens: HashMap::new(),
            quiet_projects: HashSet::new(),
            project_order: Vec::new(),
            collapsed_projects: HashSet::new(),
            joined: Vec::new(),
            apart: HashSet::new(),
            no_offer: HashSet::new(),
            seen: Vec::new(),
            waiting: Vec::new(),
            last_used: Vec::new(),
            disabled_harnesses: Vec::new(),
            default_models: HashMap::new(),
            default_efforts: HashMap::new(),
            default_extras: HashSet::new(),
            draft_extras: Vec::new(),
            thread_panels: Vec::new(),
            environments: Vec::new(),
            // Default drawer height, header included (the user can drag it).
            terminal_height: 300.,
            diff_split: false,
            wrap_code: true,
            markup_source: Vec::new(),
            scratch_view: ScratchView::default(),
            palette: PaletteChoice::default(),
            code_font: String::new(),
            syntax_theme: String::new(),
            panel_width: 440.,
            panel_max: false,
            dictation: DictationSettings::default(),
            aloud: AloudSettings::default(),
            chat_width: ChatWidth::default(),
            chat_detail: ChatDetail::default(),
            close_to_tray: true,
            ui_font: String::new(),
            diagram_font: DiagramFont::default(),
            chat_font: String::new(),
            chat_font_size: 14.,
            chat_line_height: LineHeight::default(),
            reply_font: String::new(),
            code_block_size: 13.,
            zoom: 1.,
            keys: Default::default(),
            auto_archive_days: 7,
            files_tree_right: true,
            files_by_name: false,
            notify: Default::default(),
            notifications: None,
            listen_public: false,
            sub_threads: SubThreads::default(),
            cards_flipped: Vec::new(),
            tab_labels: TabLabels::default(),
            activity_alone: false,
            delete_branch: false,
            auto_update: true,
            own_editor: String::new(),
            last_editor: String::new(),
            memory_told: false,
            say_moved: false,
            windows: Default::default(),
            version: SETTINGS_VERSION,
            look_reset: false,
            new_device: false,
            unread: None,
        }
    }
}

/// Read `path`, trying for a second: a virus scanner or a backup may hold it for a moment.
fn read(path: &std::path::Path) -> std::io::Result<Vec<u8>> {
    let mut tries = 0;
    loop {
        match std::fs::read(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound && tries < 10 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            done => return done,
        }
    }
}

impl Settings {
    /// Defaults for everything that is a preference. What the user set up stays: computers,
    /// projects and their links, shortcuts, sharing, and where the windows are. Every saved
    /// field is kept here or listed in the test `a_reset_clears_or_keeps_every_field`.
    pub fn reset(&mut self) {
        let old = std::mem::take(self);
        *self = Self {
            environments: old.environments,
            project_order: old.project_order,
            collapsed_projects: old.collapsed_projects,
            new_opens: old.new_opens,
            quiet_projects: old.quiet_projects,
            joined: old.joined,
            apart: old.apart,
            no_offer: old.no_offer,
            seen: old.seen,
            waiting: old.waiting,
            last_used: old.last_used,
            keys: old.keys,
            listen_public: old.listen_public,
            windows: old.windows,
            // A file that could not be read is still never saved over.
            unread: old.unread,
            ..Self::default()
        };
    }

    pub fn new_opens(&self, project_id: &str) -> NewOpens {
        self.new_opens.get(project_id).copied().unwrap_or_default()
    }

    pub fn harness_enabled(&self, key: &str) -> bool {
        !self.disabled_harnesses.iter().any(|k| k == key)
    }

    fn path(dir: &std::path::Path) -> PathBuf {
        dir.join("desktop.json")
    }

    /// What can be understood of a file that cannot be as a whole.
    fn in_part(file: &[u8]) -> Option<Self> {
        let mut all: serde_json::Map<String, serde_json::Value> =
            serde_json::from_slice(file).ok()?;
        all.retain(|key, value| {
            let one = serde_json::json!({ key: value });
            serde_json::from_value::<Self>(one).is_ok()
        });
        serde_json::from_value(all.into()).ok()
    }

    pub fn load(dir: &std::path::Path) -> Self {
        let path = Self::path(dir);
        let unread = |e: std::io::Error| Self {
            unread: Some(e.to_string()),
            ..Self::default()
        };
        let mut s: Self = match read(&path) {
            Ok(b) => serde_json::from_slice(&b).unwrap_or_else(|e| {
                // Keep all of it (it may hold remote pairing tokens): the next save overwrites it.
                eprintln!("desktop.json not understood ({e}); a copy is in desktop.json.bad");
                match std::fs::copy(&path, dir.join("desktop.json.bad")) {
                    Ok(_) => Self::in_part(&b).unwrap_or_default(),
                    Err(e) => unread(e),
                }
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self {
                new_device: true,
                // Nothing changed for a new user: nothing to tell.
                memory_told: true,
                ..Self::default()
            },
            Err(e) => unread(e),
        };
        // 0 -> 1: the look moves to the new defaults; everything else is kept.
        if s.version < 1 {
            let d = Self::default();
            (s.palette, s.group, s.density) = (d.palette, d.group, d.density);
            s.look_reset = true;
        }
        // 1 -> 2: the plain list was the default, and was saved whether picked or not. Once only:
        // an older build saves version 1 again.
        if s.version < 2 && s.group == Group::None && !dir.join(LIST_MOVED).exists() {
            s.group = Group::Inbox;
        }
        // 2 -> 3: who had the Session tab on show has the panel open.
        if s.version < 3 {
            s.side_open = s.places.on_show(PanelTab::Side);
            s.say_moved |= !s.new_device && !dir.join(LAYOUT_MOVED).exists();
        }
        s.version = SETTINGS_VERSION;
        if let Some(old) = s.notifications.take() {
            s.notify = crate::notify::Notify::from_old(old);
        }
        s.files_by_name |= s.places.restore();
        s
    }

    pub fn save(&self, dir: &std::path::Path) -> std::io::Result<()> {
        if let Some(e) = &self.unread {
            return Err(std::io::Error::other(e.clone()));
        }
        std::fs::create_dir_all(dir)?;
        let b = serde_json::to_vec_pretty(self)?;
        // Write a temporary file and rename it over: a crash mid-write never leaves a
        // truncated desktop.json behind.
        let tmp = dir.join("desktop.json.tmp");
        // Remote environments carry pairing tokens: owner-only from creation, like
        // `pairing.json`. A leftover tmp would keep its old mode, so it goes first.
        let _ = std::fs::remove_file(&tmp);
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        std::io::Write::write_all(&mut opts.open(&tmp)?, &b)?;
        std::fs::rename(&tmp, Self::path(dir))?;
        // Beside the file, where an older build leaves it. Without it the move only runs again.
        let _ = std::fs::write(dir.join(LIST_MOVED), "");
        let _ = std::fs::write(dir.join(LAYOUT_MOVED), "");
        Ok(())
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
        s.quiet_projects.insert(ProjectId("p".into()));
        let back: Settings = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        assert_eq!(back, s);
        assert_eq!(back.new_opens("p"), NewOpens::Default);
        assert_eq!(back.new_opens("q"), NewOpens::Fresh);
        assert!(!back.harness_enabled("opencode"));
    }

    #[core::prelude::v1::test]
    fn only_settings_from_before_the_new_layout_say_that_things_moved() {
        let dir = std::env::temp_dir().join(format!("bunshn-moved-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // A new install: nothing moved, and nothing to tell about notes.
        let new = Settings::load(&dir);
        assert!(!new.say_moved && new.memory_told);
        // As 0.5 wrote it.
        std::fs::create_dir_all(&dir).unwrap();
        let old = r#"{"theme":"mocha","details_open":true,"panel_tab":"files","panel_tabs":["diff","files"],"terminal_height":250.0,"version":2}"#;
        std::fs::write(dir.join("desktop.json"), old).unwrap();
        let mut s = Settings::load(&dir);
        assert!(s.say_moved && !s.memory_told);
        // Until it is answered, also after a restart.
        s.save(&dir).unwrap();
        assert!(Settings::load(&dir).say_moved);
        s.say_moved = false;
        s.save(&dir).unwrap();
        assert!(!Settings::load(&dir).say_moved);
        // An older build saves its own version again: still answered.
        std::fs::write(dir.join("desktop.json"), old).unwrap();
        assert!(!Settings::load(&dir).say_moved);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[core::prelude::v1::test]
    fn only_a_new_install_starts_with_summarised() {
        let dir = std::env::temp_dir().join(format!("bunshn-detail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(Settings::load(&dir).chat_detail, ChatDetail::Summarised);
        std::fs::create_dir_all(&dir).unwrap();
        let load = |file: &str| {
            std::fs::write(dir.join("desktop.json"), file).unwrap();
            Settings::load(&dir).chat_detail
        };
        let saved = [
            ("showall", ChatDetail::ShowAll),
            ("full", ChatDetail::ShowAll),
            ("little", ChatDetail::ShowAll),
            ("summarised", ChatDetail::Summarised),
            ("hidesuccessful", ChatDetail::Summarised),
            ("failed", ChatDetail::Summarised),
            ("minimal", ChatDetail::Minimal),
            ("hideall", ChatDetail::Minimal),
        ];
        for (name, detail) in saved {
            let file = format!(r#"{{"version":1,"chat_detail":"{name}"}}"#);
            assert_eq!(load(&file), detail, "{name}");
        }
        // One from before there was a choice.
        assert_eq!(load(r#"{"version":1}"#), ChatDetail::ShowAll);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[core::prelude::v1::test]
    fn the_old_notification_setting_becomes_switches_once() {
        let dir = std::env::temp_dir().join(format!("bunshn-notify-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let load = |old: &str| {
            let file = format!(r#"{{"version":1,"notifications":"{old}"}}"#);
            std::fs::write(dir.join("desktop.json"), file).unwrap();
            let n = Settings::load(&dir).notify;
            [n.needs_you, n.finished, n.failed, n.goal, n.limit]
        };
        assert_eq!(load("all"), [true; 5]);
        assert_eq!(load("needsyou"), [true, false, false, false, false]);
        assert_eq!(load("off"), [false; 5]);
        // A later choice sticks.
        let mut s = Settings::load(&dir);
        s.notify.limit = true;
        s.save(&dir).unwrap();
        assert_eq!(Settings::load(&dir), s);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[core::prelude::v1::test]
    fn a_file_from_before_the_calm_ui_resets_only_the_look_once() {
        let dir = std::env::temp_dir().join(format!("bunshn-migrate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // No file: a fresh install has nothing to reset.
        assert!(!Settings::load(&dir).look_reset);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("desktop.json"),
            r#"{"theme":"mocha","palette":"catppuccin","group":"inbox","density":"comfortable","zoom":1.5}"#,
        )
        .unwrap();
        let s = Settings::load(&dir);
        assert!(s.look_reset && s.version == SETTINGS_VERSION);
        assert_eq!(
            (s.palette, s.group, s.density),
            (PaletteChoice::Ai, Group::Inbox, Density::Compact)
        );
        assert_eq!((s.theme, s.zoom), (ThemeChoice::Mocha, 1.5));
        // Saved at the new version, a later choice sticks.
        let mut s = s;
        s.palette = PaletteChoice::Catppuccin;
        s.save(&dir).unwrap();
        let again = Settings::load(&dir);
        assert!(!again.look_reset && again.palette == PaletteChoice::Catppuccin);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The plain list was the default, and every save wrote it down: it moves to the Inbox once.
    #[core::prelude::v1::test]
    fn the_plain_list_moves_to_the_inbox_once() {
        let dir = std::env::temp_dir().join(format!("bunshn-inbox-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let load = |file: &str| {
            std::fs::write(dir.join("desktop.json"), file).unwrap();
            Settings::load(&dir)
        };
        assert_eq!(Settings::default().group, Group::Inbox);
        assert_eq!(load(r#"{"version":1,"group":"none"}"#).group, Group::Inbox);
        // Another grouping was a choice.
        let kept = load(r#"{"version":1,"group":"projects"}"#);
        assert_eq!(kept.group, Group::Projects);
        // Chosen after the move, the plain list stays.
        let mut s = load(r#"{"version":1,"group":"none"}"#);
        s.group = Group::None;
        s.save(&dir).unwrap();
        assert_eq!(Settings::load(&dir).group, Group::None);
        // An older build writes its own number again, and knows nothing of the move.
        assert_eq!(load(r#"{"version":1,"group":"none"}"#).group, Group::None);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[core::prelude::v1::test]
    fn saves_atomically_and_keeps_an_unreadable_file() {
        let dir = std::env::temp_dir().join(format!("bunshn-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut s = Settings::default();
        s.disabled_harnesses.push("grok".into());
        s.save(&dir).unwrap();
        assert!(!dir.join("desktop.json.tmp").exists());
        assert_eq!(
            Settings::load(&dir).disabled_harnesses,
            s.disabled_harnesses
        );
        // A truncated file is moved aside, not silently replaced by defaults on the next save.
        std::fs::write(dir.join("desktop.json"), "{\"theme\":").unwrap();
        assert_eq!(
            Settings::load(&dir).disabled_harnesses,
            Vec::<String>::new()
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("desktop.json.bad")).unwrap(),
            "{\"theme\":"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A new field must be put in one of the two lists, and `reset` must agree.
    #[core::prelude::v1::test]
    fn a_reset_clears_or_keeps_every_field() {
        const KEPT: &str = "environments project_order collapsed_projects new_opens \
            quiet_projects joined apart no_offer seen waiting last_used keys listen_public \
            windows version";
        const CLEARED: &str = "theme group global_thread details_open panel_tab panel_tabs tools_open_in \
            tools_window own_windows sidebar_open \
            ui_font_size reduce_motion show_timestamps steer_by_default density inbox_mode \
            disabled_harnesses default_models default_efforts default_extras draft_extras \
            thread_panels terminal_height diff_split wrap_code markup_source scratch_view \
            palette code_font syntax_theme panel_width panel_max dictation aloud chat_width \
            chat_detail close_to_tray ui_font diagram_font chat_font chat_font_size \
            chat_line_height reply_font code_block_size zoom auto_archive_days \
            files_tree_right files_by_name notify sub_threads side_open cards_flipped tab_labels \
            activity_alone delete_branch auto_update own_editor last_editor memory_told say_moved";
        let kept: Vec<&str> = KEPT.split_whitespace().collect();
        let cleared: Vec<&str> = CLEARED.split_whitespace().collect();
        // With the fields that a default file leaves out.
        let value = serde_json::to_value(Settings::default()).unwrap();
        for key in value.as_object().unwrap().keys() {
            let (k, c) = (kept.contains(&&**key), cleared.contains(&&**key));
            assert!(
                k != c,
                "{key}: list it as kept or as cleared, in one of the two"
            );
        }

        let mut s = Settings {
            environments: vec![crate::env::EnvConfig::local()],
            project_order: vec![ProjectId("a".into())],
            collapsed_projects: [ProjectId("a".into())].into(),
            new_opens: [("a".into(), NewOpens::Default)].into(),
            quiet_projects: [ProjectId("a".into())].into(),
            joined: vec![vec![ProjectId("a".into()), ProjectId("b".into())]],
            apart: [ProjectId("c".into())].into(),
            no_offer: [ProjectId("d".into())].into(),
            last_used: vec![ProjectId("a".into())],
            listen_public: true,
            zoom: 1.5,
            theme: ThemeChoice::Mocha,
            own_editor: "ed {file}".into(),
            ..Settings::default()
        };
        crate::keymap::give(
            &mut s.keys,
            crate::keymap::Cmd::ALL[0],
            vec!["ctrl-x".into()],
        );
        let before = serde_json::to_value(&s).unwrap();
        s.reset();
        let (after, new) = (serde_json::to_value(&s).unwrap(), value);
        for key in &kept {
            assert_eq!(after.get(key), before.get(key), "{key} is kept");
        }
        for key in &cleared {
            assert_eq!(after.get(key), new.get(key), "{key} is cleared");
        }
    }

    /// Settings that only moved or were renamed on screen keep their keys and values: a file
    /// written before the four groups loads and saves with nothing changed.
    #[core::prelude::v1::test]
    fn a_file_from_before_the_groups_keeps_every_value() {
        const BEFORE: &str = r#"{"theme":"mocha","group":"environment","global_thread":true,"details_open":false,"panel_tab":"context","panel_tabs":["context"],"sidebar_open":false,"ui_font_size":15.0,"reduce_motion":true,"show_timestamps":false,"steer_by_default":true,"density":"comfortable","inbox_mode":"every","new_opens":{"a":"default"},"quiet_projects":["a"],"project_order":["a"],"collapsed_projects":["a"],"joined":[["a","b"]],"apart":["a"],"no_offer":["a"],"seen":[],"waiting":[],"last_used":["a"],"disabled_harnesses":["grok"],"default_models":{"claude":"opus"},"default_efforts":{"claude":"Low"},"default_extras":["claude"],"draft_extras":[],"environments":[],"terminal_height":250.0,"diff_split":true,"wrap_code":false,"markup_source":["md"],"scratch_view":"both","palette":"sumi","code_font":"Mono","syntax_theme":"Nord","panel_width":500.0,"panel_max":true,"dictation":{"mode":"verbatim","custom":"shorter","provider":"ClaudeCode","model":"haiku","effort":"Low"},"aloud":{"voice":"bf_emma","speed":1.5,"every":true},"chat_width":"full","chat_detail":"minimal","close_to_tray":false,"ui_font":"Sans","diagram_font":"code","chat_font":"Serif","chat_font_size":16.0,"chat_line_height":"relaxed","reply_font":"Reply","code_block_size":12.0,"zoom":1.5,"keys":{"new-thread":["ctrl-x"]},"auto_archive_days":30,"files_tree_right":false,"notify":{"needs_you":true,"finished":true,"failed":true,"goal":true,"limit":true,"in_front":true,"sound":true,"mark":true},"listen_public":true,"sub_threads":"tabs","cards_flipped":["usage"],"tab_labels":"icons","activity_alone":true,"delete_branch":true,"auto_update":false,"own_editor":"ed {file}","last_editor":"Ed","memory_told":true,"windows":{},"version":1}"#;
        let dir = std::env::temp_dir().join(format!("bunshn-groups-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("desktop.json"), BEFORE).unwrap();
        let loaded = serde_json::to_value(Settings::load(&dir)).unwrap();
        let mut before: serde_json::Value = serde_json::from_str(BEFORE).unwrap();
        before["version"] = SETTINGS_VERSION.into();
        // It is also from before the new layout.
        before["say_moved"] = true.into();
        before["side_open"] = false.into();
        assert_eq!(loaded, before);
        assert!(!dir.join("desktop.json.bad").exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[core::prelude::v1::test]
    fn who_had_the_session_tab_on_show_has_the_side_panel_open() {
        let dir = std::env::temp_dir().join(format!("bunshn-side-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let load = |rest: &str| {
            let file = format!(r#"{{"zoom":1.5,{rest}}}"#);
            std::fs::write(dir.join("desktop.json"), file).unwrap();
            let s = Settings::load(&dir);
            assert!(s.zoom == 1.5 && !dir.join("desktop.json.bad").exists());
            s
        };
        let tabs = r#""panel_tab":"context","panel_tabs":["files","context"]"#;
        for (rest, open) in [
            (format!(r#""version":2,"details_open":true,{tabs}"#), true),
            (format!(r#""version":2,"details_open":false,{tabs}"#), false),
            // Behind another tab it was not on show.
            (
                r#""version":2,"details_open":true,"panel_tab":"diff","panel_tabs":["context","diff"]"#
                    .into(),
                false,
            ),
            (r#""version":2,"own_windows":["context"]"#.into(), true),
            (
                r#""version":2,"details_open":true,"panel_tabs":["diff"]"#.into(),
                false,
            ),
            // From now on the file says so itself.
            (format!(r#""version":3,"details_open":true,{tabs}"#), false),
            (r#""version":3,"side_open":true"#.into(), true),
        ] {
            let s = load(&rest);
            assert_eq!(s.side_open, open, "{rest}");
            // The same file says that things have moved.
            assert_eq!(s.say_moved, rest.contains(r#""version":2"#), "{rest}");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A newer version may have written names that this one does not know.
    #[core::prelude::v1::test]
    fn one_unknown_setting_does_not_reset_the_others() {
        let dir = std::env::temp_dir().join(format!("bunshn-newer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let kept = Settings {
            zoom: 1.5,
            disabled_harnesses: vec!["grok".into()],
            ..Settings::default()
        };
        let mut newer = serde_json::to_value(&kept).unwrap();
        newer["panel_tab"] = "tab of tomorrow".into();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("desktop.json"), newer.to_string()).unwrap();
        // Also at a second start, if nothing was saved in between.
        assert_eq!(Settings::load(&dir), kept);
        assert_eq!(Settings::load(&dir), kept);
        let whole = std::fs::read_to_string(dir.join("desktop.json.bad")).unwrap();
        assert_eq!(whole, newer.to_string());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[core::prelude::v1::test]
    fn places_of_windows_are_kept_and_files_without_them_load() {
        use crate::window_place::Place;
        let dir = std::env::temp_dir().join(format!("bunshn-places-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let load = |file: &str| {
            std::fs::write(dir.join("desktop.json"), file).unwrap();
            Settings::load(&dir)
        };
        let old = load(r#"{"version":1,"zoom":1.5}"#);
        assert!(old.windows.is_empty() && old.zoom == 1.5);
        // Without a monitor's name, as on some systems.
        let main = r#"{"x":10,"y":20,"width":900,"height":600}"#;
        let s = load(&format!(r#"{{"version":1,"windows":{{"main":{main}}}}}"#));
        let want = Place {
            monitor: None,
            x: 10.,
            y: 20.,
            width: 900.,
            height: 600.,
            maximized: false,
        };
        assert_eq!(s.windows.get("main"), Some(&want));
        s.save(&dir).unwrap();
        assert_eq!(Settings::load(&dir), s);
        // A place that cannot be read costs only the places.
        let s = load(r#"{"version":1,"zoom":1.5,"windows":{"main":{"x":"left"}}}"#);
        assert!(s.windows.is_empty() && s.zoom == 1.5);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A file another program holds is waited for, and never taken for no file.
    #[cfg(windows)]
    #[core::prelude::v1::test]
    fn a_held_file_is_not_saved_over() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = std::env::temp_dir().join(format!("bunshn-held-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let kept = Settings {
            zoom: 1.5,
            ..Settings::default()
        };
        kept.save(&dir).unwrap();
        // The holder lets others write and replace the file, but not read it.
        let hold = || {
            let mut opts = std::fs::OpenOptions::new();
            let held = opts.read(true).share_mode(6);
            held.open(dir.join("desktop.json")).unwrap()
        };
        let held = hold();
        let s = Settings::load(&dir);
        assert!(s.unread.is_some() && s.save(&dir).is_err());
        let soon = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(250));
            drop(held);
        });
        assert_eq!(Settings::load(&dir), kept);
        soon.join().unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }
}
