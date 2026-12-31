//! What the first screen of the settings says is set. The settings themselves are the app's
//! (`Prefs.kt`), but for the chats kept here.

use crate::chat::Detail;
use crate::turns::detail_words;

/// What the summaries are made of.
#[derive(uniffi::Record, Debug, Clone)]
pub struct Chosen {
    /// "system", "dark" or "light".
    pub theme: String,
    pub text_scale: f32,
    pub detail: Detail,
    /// "none" or "projects".
    pub group: String,
    pub keeps_chats: bool,
    pub notify_finished: bool,
    pub voice_first: bool,
    /// "verbatim" or a kind of rewrite.
    pub polish: String,
}

/// The line under each page of the phone's own settings.
#[derive(uniffi::Record, Debug, PartialEq)]
pub struct Summaries {
    pub appearance: String,
    pub chats: String,
    pub notifications: String,
    pub voice: String,
}

#[uniffi::export]
pub fn settings_summaries(its: Chosen) -> Summaries {
    let theme = match its.theme.as_str() {
        "dark" => "Dark",
        "light" => "Light",
        _ => "System",
    };
    let size = match its.text_scale {
        s if s < 1.0 => "small",
        s if s > 1.2 => "huge",
        s if s > 1.0 => "large",
        _ => "normal",
    };
    let list = if its.group == "projects" {
        "by project"
    } else {
        "one list"
    };
    let kept = if its.keeps_chats {
        "kept 14 days"
    } else {
        "not kept"
    };
    let start = if its.voice_first { "mic" } else { "keyboard" };
    let words = if its.polish == "verbatim" {
        "as heard"
    } else {
        "tidied"
    };
    Summaries {
        appearance: format!("{theme}, {size} text"),
        chats: format!("{}, {list}, {kept}", detail_words(its.detail).label),
        notifications: if its.notify_finished {
            "Questions and finished turns".into()
        } else {
            "Questions only".into()
        },
        voice: format!("Starts with the {start}, {words}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_screen_says_what_is_set() {
        let mut its = Chosen {
            theme: "dark".into(),
            text_scale: 1.0,
            detail: Detail::Minimal,
            group: "none".into(),
            keeps_chats: true,
            notify_finished: true,
            voice_first: true,
            polish: "clean".into(),
        };
        let said = settings_summaries(its.clone());
        assert_eq!(said.appearance, "Dark, normal text");
        assert_eq!(said.chats, "Minimal, one list, kept 14 days");
        assert_eq!(said.notifications, "Questions and finished turns");
        assert_eq!(said.voice, "Starts with the mic, tidied");

        its.theme = "system".into();
        its.text_scale = 1.3;
        its.detail = Detail::ShowAll;
        its.group = "projects".into();
        its.keeps_chats = false;
        its.notify_finished = false;
        its.voice_first = false;
        its.polish = "verbatim".into();
        let said = settings_summaries(its);
        assert_eq!(said.appearance, "System, huge text");
        assert_eq!(said.chats, "Show all, by project, not kept");
        assert_eq!(said.notifications, "Questions only");
        assert_eq!(said.voice, "Starts with the keyboard, as heard");
    }

    /// The app's sources, as the settings' rules are about them.
    fn kotlin(file: &str) -> String {
        let app = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../android/app/src/main/java/dev/bunshn/mobile/"
        );
        std::fs::read_to_string(format!("{app}{file}")).unwrap()
    }

    /// `name`, key and default of each saved setting.
    fn saved() -> Vec<(String, String, String)> {
        let line = |l: &str| {
            let (name, rest) = l.split_once(" by Saved(\"")?;
            let name = name.rsplit_once("var ")?.1;
            let (key, rest) = rest.split_once("\", ")?;
            let default = rest.strip_suffix(')')?;
            Some((name.into(), key.into(), default.into()))
        };
        kotlin("Prefs.kt").lines().filter_map(line).collect()
    }

    /// A settings file from before loads with every value the same: a saved value is found by its
    /// key, and only if its type is that of the default (`Prefs.Saved`).
    #[test]
    fn the_settings_file_is_read_as_before() {
        let now: Vec<_> = saved().into_iter().map(|(_, k, d)| (k, d)).collect();
        let before = [
            ("theme", "\"system\""),
            ("palette", "\"ai\""),
            ("font", "\"inter\""),
            ("codeFont", "\"jetbrains\""),
            ("replyFont", "\"noto\""),
            ("textScale", "1f"),
            ("readAloud", "false"),
            ("voiceFirst", "true"),
            ("polish", "\"clean\""),
            ("polishCustom", "\"\""),
            ("sendDictation", "true"),
            ("noteSize", "\"\""),
            ("notifyFinished", "true"),
            ("widgetTitles", "true"),
            ("mic", "\"auto\""),
            ("detail", "\"minimal\""),
            ("openShown", "false"),
            ("showWork", "false"),
            ("autoUpdate", "true"),
            ("group", "\"none\""),
        ];
        let before: Vec<_> = before.map(|(k, d)| (k.into(), d.into())).into();
        assert_eq!(now, before);
    }

    #[test]
    fn every_setting_has_a_page() {
        let pages = kotlin("SettingsPages.kt");
        let names: Vec<_> = saved().into_iter().map(|(name, ..)| name).collect();
        assert!(names.len() > 15);
        // What the app keeps for itself.
        for name in names
            .iter()
            .filter(|n| !["noteSize", "showWork"].contains(&n.as_str()))
        {
            let used = pages
                .split(&format!("prefs.{name}"))
                .skip(1)
                .any(|after| !after.starts_with(|c: char| c.is_alphanumeric()));
            assert!(used, "{name} is on no page");
        }
    }
}
