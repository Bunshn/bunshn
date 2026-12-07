//! The whole UI: pairing, the thread list and one thread's chat. State lives in
//! `model::State`; this file draws it and turns taps into requests.

use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use bunshn_protocol::{
    ApprovalDecision, MAX_TRANSCRIBE_SAMPLES, PAIR_CODE_PREFIX, Pairing, Request, Response,
    ThreadId, ThreadStatus,
};
use makepad_widgets::{
    permission::{Permission, PermissionStatus},
    *,
};

use crate::{
    model::{Conn, Diagram, ListRow, Row, State, clip, status_word, to_pcm16k, tool_line},
    net::{Net, NetMsg},
};

live_design! {
    use link::theme::*;
    use link::shaders::*;
    use link::widgets::*;

    // Catppuccin Mocha, as in the desktop app (source of truth: the Bunshn brand repo).
    BASE = #1e1e2e
    MANTLE = #181825
    SURFACE = #313244
    TEXT = #cdd6f4
    SUBTEXT = #a6adc8
    BLUE = #89b4fa
    RED = #f38ba8
    GREEN = #a6e3a1
    PEACH = #fab387

    Body = <Label> {
        width: Fill
        draw_text: { color: (TEXT), wrap: Word, text_style: { font_size: 11 } }
    }
    Small = <Body> {
        draw_text: { color: (SUBTEXT), text_style: { font_size: 9 } }
    }
    Heading = <Label> {
        draw_text: { color: (TEXT), text_style: <THEME_FONT_BOLD> { font_size: 13 } }
    }
    Header = <View> {
        width: Fill, height: Fit
        padding: { left: 12, right: 12, top: 10, bottom: 10 }
        spacing: 10
        align: { y: 0.5 }
        show_bg: true
        draw_bg: { color: (MANTLE) }
    }
    Card = <RoundedView> {
        width: Fill, height: Fit
        flow: Down, spacing: 6
        padding: 12
        draw_bg: { color: (SURFACE), border_radius: 8.0 }
    }

    // A round button whose icon is drawn in the shader: 0 send arrow, 1 mic, 2 stop square, 3 back, 4 loudspeaker.
    IconBtn = <Button> {
        width: 40, height: 40
        margin: 0, padding: 0
        text: ""
        draw_bg: {
            instance icon: 0.0
            instance fill: #45475a
            instance ink: #cdd6f4
            fn pixel(self) -> vec4 {
                let sdf = Sdf2d::viewport(self.pos * self.rect_size);
                let c = self.rect_size * 0.5;
                sdf.circle(c.x, c.y, min(c.x, c.y) - 1.0);
                sdf.fill(mix(self.fill, #fff, self.down * 0.25));
                if self.icon < 0.5 {
                    sdf.move_to(c.x, c.y + 7.0);
                    sdf.line_to(c.x, c.y - 7.0);
                    sdf.move_to(c.x - 6.0, c.y - 1.0);
                    sdf.line_to(c.x, c.y - 7.0);
                    sdf.line_to(c.x + 6.0, c.y - 1.0);
                    sdf.stroke(self.ink, 2.0);
                } else if self.icon < 1.5 {
                    sdf.box(c.x - 3.5, c.y - 10.0, 7.0, 12.0, 3.5);
                    sdf.fill(self.ink);
                    sdf.move_to(c.x - 6.5, c.y - 2.0);
                    sdf.line_to(c.x - 6.5, c.y);
                    sdf.line_to(c.x - 4.5, c.y + 4.0);
                    sdf.line_to(c.x, c.y + 5.5);
                    sdf.line_to(c.x + 4.5, c.y + 4.0);
                    sdf.line_to(c.x + 6.5, c.y);
                    sdf.line_to(c.x + 6.5, c.y - 2.0);
                    sdf.move_to(c.x, c.y + 5.5);
                    sdf.line_to(c.x, c.y + 9.5);
                    sdf.stroke(self.ink, 1.6);
                } else if self.icon < 2.5 {
                    sdf.rect(c.x - 5.5, c.y - 5.5, 11.0, 11.0);
                    sdf.fill(self.ink);
                } else if self.icon > 3.5 {
                    // A loudspeaker with one sound wave.
                    sdf.move_to(c.x - 8.0, c.y - 3.0);
                    sdf.line_to(c.x - 4.0, c.y - 3.0);
                    sdf.line_to(c.x + 1.0, c.y - 7.5);
                    sdf.line_to(c.x + 1.0, c.y + 7.5);
                    sdf.line_to(c.x - 4.0, c.y + 3.0);
                    sdf.line_to(c.x - 8.0, c.y + 3.0);
                    sdf.close_path();
                    sdf.fill(self.ink);
                    sdf.move_to(c.x + 4.5, c.y - 5.0);
                    sdf.line_to(c.x + 7.0, c.y);
                    sdf.line_to(c.x + 4.5, c.y + 5.0);
                    sdf.stroke(self.ink, 1.6);
                } else {
                    sdf.move_to(c.x + 3.0, c.y - 7.0);
                    sdf.line_to(c.x - 4.0, c.y);
                    sdf.line_to(c.x + 3.0, c.y + 7.0);
                    sdf.stroke(self.ink, 2.0);
                }
                return sdf.result;
            }
        }
    }

    // A text button: a flat rounded pill. `Primary` is the one action a screen wants.
    Pill = <Button> {
        height: 34
        padding: { left: 14, right: 14 }
        draw_text: {
            color: (TEXT), color_hover: (TEXT), color_down: (TEXT), color_focus: (TEXT)
            text_style: { font_size: 10 }
        }
        draw_bg: {
            instance fill: #45475a
            fn pixel(self) -> vec4 {
                let sdf = Sdf2d::viewport(self.pos * self.rect_size);
                sdf.box(0.5, 0.5, self.rect_size.x - 1.0, self.rect_size.y - 1.0, 8.0);
                sdf.fill(mix(self.fill, #fff, self.down * 0.2));
                return sdf.result;
            }
        }
    }
    Primary = <Pill> {
        draw_text: { color: (BASE), color_hover: (BASE), color_down: (BASE), color_focus: (BASE) }
        draw_bg: { fill: (BLUE) }
    }
    // A text field without Makepad's bevel; it sits on a card.
    Field = <TextInput> {
        width: Fill
        draw_bg: {
            fn pixel(self) -> vec4 {
                return vec4(0.0, 0.0, 0.0, 0.0);
            }
        }
        draw_text: {
            color: (TEXT), color_hover: (TEXT), color_focus: (TEXT)
            color_empty: (SUBTEXT), color_empty_hover: (SUBTEXT), color_empty_focus: (SUBTEXT)
            text_style: { font_size: 11 }
        }
    }

    ThreadList = {{ThreadList}} {
        width: Fill, height: Fill
        list = <PortalList> {
            width: Fill, height: Fill
            ProjectRow = <View> {
                width: Fill, height: Fit
                padding: { left: 16, right: 12, top: 18, bottom: 6 }
                align: { y: 0.5 }
                name = <Small> { text: "" }
                new_thread = <Pill> { height: 28, padding: { left: 12, right: 12 }, text: "New" }
            }
            ThreadRow = <View> {
                width: Fill, height: Fit
                cursor: Hand
                spacing: 10
                align: { y: 0.5 }
                padding: { left: 16, right: 16, top: 13, bottom: 13 }
                title = <Body> { text: "" }
                status = <Small> { width: Fit, text: "" }
            }
        }
    }

    Timeline = {{Timeline}} {
        width: Fill, height: Fill
        list = <PortalList> {
            width: Fill, height: Fill
            auto_tail: true
            UserRow = <View> {
                width: Fill, height: Fit
                padding: { left: 48, right: 12, top: 6, bottom: 6 }
                <Card> { text = <Body> { text: "" } }
            }
            AssistantRow = <View> {
                width: Fill, height: Fit
                padding: { left: 14, right: 14, top: 6, bottom: 6 }
                text = <Markdown> {
                    width: Fill, height: Fit, body: ""
                    font_size: 11, font_color: (TEXT)
                    paragraph_spacing: 10
                    heading_base_scale: 1.6
                    draw_normal: { color: (TEXT), text_style: { font_size: 11 } }
                    draw_italic: { color: (TEXT), text_style: { font_size: 11 } }
                    draw_bold: { color: (TEXT), text_style: { font_size: 11 } }
                    draw_bold_italic: { color: (TEXT), text_style: { font_size: 11 } }
                    draw_fixed: { color: (TEXT), text_style: { font_size: 10 } }
                    draw_block: {
                        line_color: (SUBTEXT)
                        sep_color: (SURFACE)
                        quote_bg_color: (SURFACE)
                        quote_fg_color: (TEXT)
                        code_color: (MANTLE)
                    }
                }
            }
            DiagramRow = <View> {
                width: Fill, height: Fit
                padding: { left: 12, right: 12, top: 6, bottom: 6 }
                img = <Image> { width: Fill, height: Fit, fit: Horizontal }
            }
            NoteRow = <View> {
                width: Fill, height: Fit
                padding: { left: 14, right: 14, top: 4, bottom: 4 }
                text = <Small> { text: "" }
            }
            ToolRow = <View> {
                width: Fill, height: Fit
                padding: { left: 14, right: 14, top: 2, bottom: 2 }
                text = <Small> { text: "" }
            }
            ApprovalRow = <View> {
                width: Fill, height: Fit
                padding: { left: 12, right: 12, top: 6, bottom: 6 }
                <Card> {
                    title = <Body> { text: "", draw_text: { color: (PEACH) } }
                    summary = <Small> { text: "" }
                    <View> {
                        width: Fill, height: Fit, spacing: 10
                        allow = <Primary> { text: "Allow" }
                        deny = <Pill> { text: "Deny" }
                    }
                }
            }
        }
    }

    App = {{App}} {
        ui: <Window> {
            window: { inner_size: vec2(400, 800), title: "Bunshn" }
            caption_bar = { caption_label = { label = { text: "Bunshn" } } }
            pass: { clear_color: (BASE) }
            body = {
                flow: Down

                pair_page = <View> {
                    visible: false
                    width: Fill, height: Fill
                    flow: Down, spacing: 12
                    padding: 20
                    <Heading> { text: "Pair with a Bunshn server" }
                    <Small> {
                        text: "On the machine that runs your agents:\n\n  bunshn-server pair\n\nScan the QR code it prints, or paste the bunshn://pair link. The server must listen beyond loopback (--addr 0.0.0.0:7878)."
                    }
                    scan_button = <Primary> { width: Fill, height: 44, text: "Scan QR code" }
                    scan_view = <Image> { visible: false, width: Fill, height: Fit, fit: Horizontal }
                    <Card> {
                        padding: { left: 6, right: 6, top: 4, bottom: 4 }
                        pair_input = <Field> { empty_text: "bunshn://pair?addr=..." }
                    }
                    pair_button = <Pill> { width: Fill, height: 44, text: "Connect" }
                    pair_error = <Body> { text: "", draw_text: { color: (RED) } }
                }

                list_page = <View> {
                    visible: false
                    width: Fill, height: Fill
                    flow: Down
                    <Header> {
                        <Heading> { text: "Bunshn" }
                        list_conn = <Small> { text: "Connecting" }
                        unpair = <Pill> { text: "Unpair" }
                    }
                    thread_list = <ThreadList> {}
                }

                chat_page = <View> {
                    visible: false
                    width: Fill, height: Fill
                    flow: Down
                    <Header> {
                        back = <IconBtn> { draw_bg: { icon: 3.0, fill: (SURFACE) } }
                        chat_title = <Body> { text: "" }
                        chat_status = <Small> { width: Fit, margin: { right: 4 }, text: "" }
                        speak = <IconBtn> { draw_bg: { icon: 4.0, fill: (SURFACE), ink: (SUBTEXT) } }
                    }
                    timeline = <Timeline> {}
                    chat_error = <Body> {
                        width: Fill
                        margin: { left: 14, right: 14 }
                        text: "", draw_text: { color: (RED) }
                    }
                    <View> {
                        width: Fill, height: Fit
                        padding: { left: 10, right: 10, top: 6, bottom: 10 }
                        // One rounded card: the text grows upwards, the buttons stay at the bottom.
                        <RoundedView> {
                            width: Fill, height: Fit
                            padding: { left: 12, right: 6, top: 6, bottom: 6 }
                            spacing: 6
                            align: { y: 1.0 }
                            draw_bg: { color: (SURFACE), border_radius: 13.0 }
                            composer = <Field> {
                                margin: { bottom: 4 }
                                empty_text: "Message"
                                is_multiline: true
                            }
                            mic = <IconBtn> { draw_bg: { icon: 1.0 } }
                            send = <IconBtn> { draw_bg: { fill: (BLUE), ink: (BASE) } }
                            stop = <IconBtn> { visible: false, draw_bg: { icon: 2.0, fill: (RED), ink: (BASE) } }
                        }
                    }
                }
            }
        }
    }
}

app_main!(App);

/// A render thread's result: the diagram's source and its image.
#[derive(Debug)]
struct DiagramDone(String, Diagram);

/// From the camera thread while scanning: a preview picture (BGRA, width, height) or the text
/// of a QR code.
#[derive(Debug)]
enum Scan {
    Frame(Mutex<Vec<u32>>, usize, usize),
    Code(String),
}

/// Ask for the camera. False when the user still has to answer Android's question.
#[cfg(target_os = "android")]
fn camera_allowed() -> bool {
    use makepad_widgets::makepad_platform::os::linux::android::android_jni as jni;
    // Makepad's own permission type covers only the microphone, so no answer comes back.
    const CAMERA: &str = "android.permission.CAMERA";
    unsafe {
        if jni::to_java_check_permission(CAMERA) == 1 {
            return true;
        }
        jni::to_java_request_permission(CAMERA, 0);
    }
    false
}

#[cfg(not(target_os = "android"))]
fn camera_allowed() -> bool {
    true
}

/// How the mic button looks.
enum Mic {
    Idle,
    Recording,
    Busy,
}

/// "Needs you" in peach, anything else in blue.
fn status_color(status: ThreadStatus) -> Vec4 {
    match status {
        ThreadStatus::NeedsYou => vec4(0.980, 0.702, 0.529, 1.0),
        _ => vec4(0.537, 0.706, 0.980, 1.0),
    }
}

/// Draws `State::list`.
#[derive(Live, LiveHook, Widget)]
pub struct ThreadList {
    #[deref]
    view: View,
}

impl Widget for ThreadList {
    fn draw_walk(&mut self, cx: &mut Cx2d, scope: &mut Scope, walk: Walk) -> DrawStep {
        while let Some(item) = self.view.draw_walk(cx, scope, walk).step() {
            let list_ref = item.as_portal_list();
            let Some(mut list) = list_ref.borrow_mut() else {
                continue;
            };
            let Some(state) = scope.data.get::<State>() else {
                continue;
            };
            list.set_item_range(cx, 0, state.list.len());
            while let Some(id) = list.next_visible_item(cx) {
                let item = match state.list.get(id) {
                    Some(ListRow::Project(name)) => {
                        let item = list.item(cx, id, live_id!(ProjectRow));
                        item.label(ids!(name)).set_text(cx, &name.to_uppercase());
                        item
                    }
                    Some(ListRow::Thread(i)) => {
                        let t = &state.threads[*i];
                        let item = list.item(cx, id, live_id!(ThreadRow));
                        item.label(ids!(title)).set_text(cx, &clip(&t.title, 34));
                        let status = item.label(ids!(status));
                        status.set_text(cx, status_word(t.status));
                        let color = status_color(t.status);
                        status.apply_over(cx, live! { draw_text: { color: (color) } });
                        item
                    }
                    // Past the end: drawing nothing is what stops the list asking for more.
                    None => continue,
                };
                item.draw_all(cx, &mut Scope::empty());
            }
        }
        DrawStep::done()
    }

    fn handle_event(&mut self, cx: &mut Cx, event: &Event, scope: &mut Scope) {
        self.view.handle_event(cx, event, scope)
    }
}

/// Draws `State::rows` and the streaming bubble after them.
#[derive(Live, LiveHook, Widget)]
pub struct Timeline {
    #[deref]
    view: View,
    /// Diagram images on the GPU, by source.
    #[rust]
    textures: HashMap<String, Texture>,
}

impl Widget for Timeline {
    fn draw_walk(&mut self, cx: &mut Cx2d, scope: &mut Scope, walk: Walk) -> DrawStep {
        while let Some(item) = self.view.draw_walk(cx, scope, walk).step() {
            let list_ref = item.as_portal_list();
            let Some(mut list) = list_ref.borrow_mut() else {
                continue;
            };
            let Some(state) = scope.data.get::<State>() else {
                continue;
            };
            // The list only snaps to its end when the row count changes, so a last row that
            // grows (streaming text) would run off the bottom. Changing the count and back
            // makes it snap again; it does nothing once the user has scrolled away.
            let live = state.live_rows();
            let count = state.rows.len() + live.len();
            list.set_item_range(cx, 0, count + 1);
            list.set_item_range(cx, 0, count);
            while let Some(id) = list.next_visible_item(cx) {
                let item = match state.rows.get(id) {
                    Some(Row::User(text)) => {
                        let item = list.item(cx, id, live_id!(UserRow));
                        item.label(ids!(text)).set_text(cx, text);
                        item
                    }
                    Some(Row::Assistant(text)) => {
                        let item = list.item(cx, id, live_id!(AssistantRow));
                        item.markdown(ids!(text)).set_text(cx, text);
                        item
                    }
                    Some(Row::Diagram { src, .. }) => {
                        let texture = self.textures.get(src).cloned().or_else(|| {
                            let Some(Diagram::Ready(png)) = state.diagrams.get(src) else {
                                return None;
                            };
                            let t = image_cache::ImageBuffer::from_png(png)
                                .ok()?
                                .into_new_texture(cx);
                            // A thread rarely holds many; start again rather than track use.
                            if self.textures.len() >= 12 {
                                self.textures.clear();
                            }
                            self.textures.insert(src.clone(), t.clone());
                            Some(t)
                        });
                        match texture {
                            Some(t) => {
                                let item = list.item(cx, id, live_id!(DiagramRow));
                                item.image(ids!(img)).set_texture(cx, Some(t));
                                item
                            }
                            None => {
                                let note = match state.diagrams.get(src) {
                                    Some(Diagram::Failed(e)) => {
                                        format!("Could not draw this diagram: {e}\n\n{src}")
                                    }
                                    _ => "Drawing the diagram…".to_owned(),
                                };
                                let item = list.item(cx, id, live_id!(NoteRow));
                                item.label(ids!(text)).set_text(cx, &note);
                                item
                            }
                        }
                    }
                    Some(Row::Note(text)) => {
                        let item = list.item(cx, id, live_id!(NoteRow));
                        item.label(ids!(text)).set_text(cx, text);
                        item
                    }
                    Some(Row::Tool {
                        name, summary, ok, ..
                    }) => {
                        let item = list.item(cx, id, live_id!(ToolRow));
                        item.label(ids!(text))
                            .set_text(cx, &tool_line(name, summary, *ok));
                        item
                    }
                    Some(Row::Approval { tool, summary, .. }) => {
                        let item = list.item(cx, id, live_id!(ApprovalRow));
                        item.label(ids!(title))
                            .set_text(cx, &format!("Allow {tool}?"));
                        item.label(ids!(summary)).set_text(cx, summary);
                        item
                    }
                    None => match live.get(id - state.rows.len()) {
                        Some(text) => {
                            let item = list.item(cx, id, live_id!(AssistantRow));
                            item.markdown(ids!(text)).set_text(cx, text);
                            item
                        }
                        None => continue,
                    },
                };
                item.draw_all(cx, &mut Scope::empty());
            }
        }
        DrawStep::done()
    }

    fn handle_event(&mut self, cx: &mut Cx, event: &Event, scope: &mut Scope) {
        self.view.handle_event(cx, event, scope)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Pair,
    List,
    Chat,
}

/// What a request was for, so its answer can be placed.
enum Pending {
    Timeline(ThreadId),
    NewThread,
    Transcribe,
    /// Speech for the reply being read, with the read-aloud run it belongs to.
    Speak(u64),
    /// Only a failure needs showing.
    Other,
}

/// Speech waiting to be played: 24 kHz mono from the server, read by the audio thread.
#[derive(Default)]
struct Playback {
    samples: VecDeque<f32>,
    /// Position between two samples, for resampling to the device's rate.
    frac: f64,
}

/// The server voice. shortcut: one fixed voice, add a setting when there is a settings page.
const VOICE: &str = "bf_emma";

/// Mic samples gathered by the audio thread.
#[derive(Default)]
struct Recording {
    on: bool,
    rate: f64,
    samples: Vec<f32>,
}

#[derive(Live, LiveHook)]
pub struct App {
    #[live]
    ui: WidgetRef,
    #[rust]
    state: State,
    #[rust]
    net: Option<Net>,
    #[rust]
    pending: HashMap<u64, Pending>,
    #[rust]
    recording: Arc<Mutex<Recording>>,
    #[rust]
    mic_inputs: Vec<AudioDeviceId>,
    /// The audio callback is registered (once, on the first recording).
    #[rust]
    mic_started: bool,
    /// Read finished replies aloud (the loudspeaker button).
    #[rust]
    speak_on: bool,
    /// Paragraphs still to fetch as speech, in order; one request is out at a time.
    #[rust]
    speech: VecDeque<String>,
    /// Counts read-aloud runs, so speech that arrives after a stop is dropped.
    #[rust]
    speech_run: u64,
    #[rust]
    playback: Arc<Mutex<Playback>>,
    #[rust]
    speaker_outputs: Vec<AudioDeviceId>,
    /// The playback callback is registered (once, on the first speech).
    #[rust]
    speaker_started: bool,
    /// The camera is on and frames are being read for a QR code.
    #[rust]
    scanning: Arc<AtomicBool>,
    /// The camera callback is registered (once, on the first scan).
    #[rust]
    scan_started: bool,
    /// The back camera and the frame size to read, once the cameras are known.
    #[rust]
    camera: Option<(VideoInputId, VideoFormatId)>,
}

impl LiveRegister for App {
    fn live_register(cx: &mut Cx) {
        makepad_widgets::live_design(cx);
    }
}

/// Where the pairing is kept: the app's private folder on a phone, the working folder on a
/// desktop (development).
fn pairing_file(cx: &Cx) -> PathBuf {
    PathBuf::from(cx.get_data_dir().unwrap_or_else(|| ".".into())).join("pairing.json")
}

/// A pasted pairing: the `bunshn://pair` link, or the contents of a `pairing.json`.
fn parse_pairing(text: &str) -> Option<Pairing> {
    bunshn_client::parse_pair_link(text).or_else(|| serde_json::from_str(text.trim()).ok())
}

impl App {
    /// Use a pasted or scanned pairing: keep it for the next launch and connect.
    fn pair(&mut self, cx: &mut Cx, text: &str) {
        let Some(p) = parse_pairing(text) else {
            let note = "That is not a bunshn://pair link.";
            self.ui.label(ids!(pair_error)).set_text(cx, note);
            return;
        };
        self.ui.label(ids!(pair_error)).set_text(cx, "");
        // A pairing code is not worth keeping: the token it is swapped for is saved when it
        // arrives (`NetMsg::Paired`).
        if !p.token.starts_with(PAIR_CODE_PREFIX) {
            self.save_pairing(cx, &p);
        }
        self.stop_scan(cx);
        // The link is spent (or holds a token): do not leave it on the screen.
        self.ui.text_input(ids!(pair_input)).set_text(cx, "");
        self.connect(cx, p);
    }

    /// Keep the pairing for the next launch.
    fn save_pairing(&mut self, cx: &mut Cx, p: &Pairing) {
        let saved = serde_json::to_string(p)
            .map_err(std::io::Error::other)
            .and_then(|s| std::fs::write(pairing_file(cx), s));
        if let Err(e) = saved {
            let note = format!("Could not save the pairing: {e}");
            self.ui.label(ids!(pair_error)).set_text(cx, &note);
        }
    }

    fn toggle_scan(&mut self, cx: &mut Cx) {
        if self.scanning.load(Ordering::Relaxed) {
            return self.stop_scan(cx);
        }
        if !camera_allowed() {
            let note = "Allow the camera, then tap Scan QR code again.";
            self.ui.label(ids!(pair_error)).set_text(cx, note);
            return;
        }
        self.scanning.store(true, Ordering::Relaxed);
        self.ui.label(ids!(pair_error)).set_text(cx, "");
        self.ui
            .button(ids!(scan_button))
            .set_text(cx, "Stop scanning");
        if !self.scan_started {
            self.scan_started = true;
            let scanning = self.scanning.clone();
            let mut frames = 0u32;
            // Registering asks the platform for its cameras (`handle_video_inputs`).
            cx.video_input(0, move |frame| {
                frames += 1;
                // The camera gives ~30 frames a second; 5 are plenty to aim and to read.
                if !scanning.load(Ordering::Relaxed) || !frames.is_multiple_of(6) {
                    return;
                }
                let (w, h) = (frame.format.width, frame.format.height);
                // The first plane of a YUV frame is the brightness, a byte per pixel.
                // shortcut: rows are taken as `w` bytes long; a camera that pads its rows
                // would give a slanted picture, upgrade by reading the row stride.
                let luma: &[u8] = match &frame.data {
                    VideoBufferRefData::U8(d) => d,
                    VideoBufferRefData::U32(d) => unsafe {
                        std::slice::from_raw_parts(d.as_ptr().cast(), d.len() * 4)
                    },
                };
                if let Some(text) = crate::scan::decode(luma, w, h) {
                    Cx::post_action(Scan::Code(text));
                } else {
                    let (px, pw, ph) = crate::scan::preview(luma, w, h);
                    Cx::post_action(Scan::Frame(Mutex::new(px), pw, ph));
                }
            });
        }
        if let Some(camera) = self.camera {
            cx.use_video_input(&[camera]);
        }
    }

    fn stop_scan(&mut self, cx: &mut Cx) {
        if self.scanning.swap(false, Ordering::Relaxed) {
            cx.use_video_input(&[]);
        }
        self.ui
            .button(ids!(scan_button))
            .set_text(cx, "Scan QR code");
        self.ui.image(ids!(scan_view)).set_visible(cx, false);
    }

    fn show(&mut self, cx: &mut Cx, page: Page) {
        for (id, p) in [
            (ids!(pair_page), Page::Pair),
            (ids!(list_page), Page::List),
            (ids!(chat_page), Page::Chat),
        ] {
            self.ui.view(id).set_visible(cx, p == page);
        }
        self.ui.redraw(cx);
    }

    fn connect(&mut self, cx: &mut Cx, pairing: Pairing) {
        self.state = State::default();
        self.net = Some(Net::start(pairing));
        self.show(cx, Page::List);
        self.refresh(cx);
    }

    fn request(&mut self, req: Request, what: Pending) {
        if let Some(net) = &mut self.net {
            let id = net.send(req);
            self.pending.insert(id, what);
        }
    }

    /// Copy the parts of the state that live in plain widgets (the lists read it themselves).
    fn refresh(&mut self, cx: &mut Cx) {
        let conn = match &self.state.conn {
            Conn::Connecting => "Connecting".to_owned(),
            Conn::Online => "Connected".to_owned(),
            Conn::Offline(why) => format!("Offline: {why}"),
        };
        self.ui.label(ids!(list_conn)).set_text(cx, &conn);
        if let Some(t) = self.state.open_thread() {
            let status = match (&self.state.conn, t.status) {
                (Conn::Online, s) => status_word(s).to_owned(),
                _ => conn,
            };
            let working = t.status != ThreadStatus::Idle;
            let title = t.title.clone();
            self.ui
                .label(ids!(chat_title))
                .set_text(cx, &clip(&title, 26));
            let color = status_color(t.status);
            let chat_status = self.ui.label(ids!(chat_status));
            chat_status.set_text(cx, &status);
            chat_status.apply_over(cx, live! { draw_text: { color: (color) } });
            self.ui.button(ids!(stop)).set_visible(cx, working);
            self.ui.button(ids!(send)).set_visible(cx, !working);
        }
        self.ui.redraw(cx);
    }

    fn open_thread(&mut self, cx: &mut Cx, id: ThreadId) {
        self.state.open = Some(id.clone());
        self.state.rows.clear();
        self.state.diagrams.clear();
        self.state.live = None;
        self.ui.label(ids!(chat_error)).set_text(cx, "");
        self.request(
            Request::GetTimeline {
                thread_id: id.clone(),
            },
            Pending::Timeline(id),
        );
        self.show(cx, Page::Chat);
        self.refresh(cx);
    }

    fn close_thread(&mut self, cx: &mut Cx) {
        self.state.open = None;
        self.show(cx, Page::List);
    }

    fn send_prompt(&mut self, cx: &mut Cx) {
        let input = self.ui.text_input(ids!(composer));
        let text = input.text().trim().to_owned();
        let Some(thread_id) = self.state.open.clone() else {
            return;
        };
        if text.is_empty() {
            return;
        }
        // A thread made with "New" takes its title from the first prompt, as on the desktop.
        if self.state.rows.is_empty()
            && self
                .state
                .open_thread()
                .is_some_and(|t| t.title == NEW_TITLE)
        {
            let title: String = text.lines().next().unwrap_or("").chars().take(60).collect();
            self.request(
                Request::RenameThread {
                    thread_id: thread_id.clone(),
                    title,
                },
                Pending::Other,
            );
        }
        self.request(Request::SendPrompt { thread_id, text }, Pending::Other);
        input.set_text(cx, "");
        self.ui
            .portal_list(ids!(timeline.list))
            .set_tail_range(true);
    }

    fn net_msg(&mut self, cx: &mut Cx, msg: &NetMsg) {
        match msg {
            NetMsg::Online(snapshot) => {
                self.state.conn = Conn::Online;
                if let Some(s) = snapshot {
                    self.state.apply_snapshot(s.clone());
                }
                // Streaming text is not replayed, so read the open thread again.
                if let Some(id) = self.state.open.clone() {
                    self.request(
                        Request::GetTimeline {
                            thread_id: id.clone(),
                        },
                        Pending::Timeline(id),
                    );
                }
            }
            NetMsg::Offline(why) => {
                self.state.conn = Conn::Offline(why.clone());
                self.pending.clear();
            }
            NetMsg::Paired(pairing) => self.save_pairing(cx, pairing),
            NetMsg::PairFailed(why) => {
                self.net = None;
                self.pending.clear();
                self.show(cx, Page::Pair);
                let note = format!(
                    "That code did not work. A code lasts 5 minutes and works once; show a \
                     new one and scan again. ({why})"
                );
                self.ui.label(ids!(pair_error)).set_text(cx, &note);
            }
            NetMsg::Event(e) => {
                self.state.apply_event(e.clone());
                if let bunshn_protocol::Event::TurnCompleted { thread_id, .. } = e
                    && self.speak_on
                    && self.state.open.as_ref() == Some(thread_id)
                {
                    self.stop_speech(cx);
                    self.speech = crate::model::speakable(&self.state.rows).into();
                    self.next_speech();
                }
            }
            NetMsg::Ephemeral(e) => self.state.apply_ephemeral(e.clone()),
            NetMsg::Response(id, result) => {
                let what = self.pending.remove(id).unwrap_or(Pending::Other);
                match (what, result) {
                    (Pending::Timeline(thread), Ok(Response::Timeline(t)))
                        if self.state.open.as_ref() == Some(&thread) =>
                    {
                        self.state.set_timeline(t.clone());
                        self.ui
                            .portal_list(ids!(timeline.list))
                            .set_tail_range(true);
                    }
                    (Pending::NewThread, Ok(Response::Thread(t))) => {
                        self.state
                            .apply_event(bunshn_protocol::Event::ThreadCreated(t.clone()));
                        self.open_thread(cx, t.id.clone());
                    }
                    (Pending::Speak(run), Ok(Response::Audio { pcm, .. }))
                        if run == self.speech_run =>
                    {
                        self.play(cx, pcm);
                        self.next_speech();
                    }
                    (Pending::Speak(run), Err(e)) if run == self.speech_run => {
                        self.speech.clear();
                        self.error(cx, &e.message);
                    }
                    (Pending::Speak(_), _) => {}
                    (Pending::Transcribe, result) => {
                        self.mic_look(cx, Mic::Idle);
                        match result {
                            Ok(Response::Text(text)) => {
                                let input = self.ui.text_input(ids!(composer));
                                let before = input.text();
                                let gap = if before.is_empty() || before.ends_with(' ') {
                                    ""
                                } else {
                                    " "
                                };
                                input.set_text(cx, &format!("{before}{gap}{text}"));
                            }
                            Ok(_) => {}
                            Err(e) => self.error(cx, &e.message),
                        }
                    }
                    (_, Err(e)) => self.error(cx, &e.message),
                    _ => {}
                }
            }
        }
        self.draw_new_diagrams();
        self.refresh(cx);
    }

    /// Start a render thread for each diagram in the timeline that has no image yet.
    fn draw_new_diagrams(&mut self) {
        for row in &self.state.rows {
            let Row::Diagram { kind, src } = row else {
                continue;
            };
            if self.state.diagrams.contains_key(src) {
                continue;
            }
            self.state.diagrams.insert(src.clone(), Diagram::Pending);
            let (kind, src) = (*kind, src.clone());
            std::thread::spawn(move || {
                let image = match crate::diagram::render(kind, &src) {
                    Ok(png) => Diagram::Ready(png),
                    Err(e) => Diagram::Failed(e),
                };
                Cx::post_action(DiagramDone(src, image));
            });
        }
    }

    fn error(&mut self, cx: &mut Cx, message: &str) {
        self.ui.label(ids!(chat_error)).set_text(cx, message);
    }

    /// Mic button: start recording, or stop and send the clip to the server for its text.
    fn mic_look(&mut self, cx: &mut Cx, look: Mic) {
        // (icon, fill, ink): the Mocha surface1/text, red/base and surface0/overlay0.
        let (icon, fill, ink) = match look {
            Mic::Idle => (1.0, 0x45475a, 0xcdd6f4),
            Mic::Recording => (2.0, 0xf38ba8, 0x1e1e2e),
            // Transcribing: dimmed until the text arrives.
            Mic::Busy => (1.0, 0x313244, 0x6c7086),
        };
        let rgb = |c: u32| {
            let ch = |s: u32| ((c >> s) & 0xff) as f32 / 255.0;
            vec4(ch(16), ch(8), ch(0), 1.0)
        };
        let (fill, ink) = (rgb(fill), rgb(ink));
        let over = live! { draw_bg: { icon: (icon), fill: (fill), ink: (ink) } };
        self.ui.button(ids!(mic)).apply_over(cx, over);
    }

    /// Ask the server for the next paragraph's speech.
    fn next_speech(&mut self) {
        if let Some(text) = self.speech.pop_front() {
            let voice = VOICE.to_owned();
            self.request(
                Request::Speak { text, voice },
                Pending::Speak(self.speech_run),
            );
        }
    }

    /// Queue speech for the audio thread, opening the output on first use.
    fn play(&mut self, cx: &mut Cx, pcm: &[i16]) {
        if !self.speaker_started {
            self.speaker_started = true;
            let playback = self.playback.clone();
            cx.audio_output(0, move |info, buffer| {
                let mut p = playback.lock().unwrap_or_else(|e| e.into_inner());
                // Server samples per device sample; linear interpolation between them.
                let step = 24_000. / info.sample_rate;
                for i in 0..buffer.frame_count() {
                    let a = p.samples.front().copied().unwrap_or(0.);
                    let b = p.samples.get(1).copied().unwrap_or(a);
                    let v = a + (b - a) * p.frac as f32;
                    for c in 0..buffer.channel_count() {
                        buffer.channel_mut(c)[i] = v;
                    }
                    p.frac += step;
                    while p.frac >= 1. {
                        p.frac -= 1.;
                        p.samples.pop_front();
                    }
                }
            });
        }
        cx.use_audio_outputs(&self.speaker_outputs);
        let mut p = self.playback.lock().unwrap_or_else(|e| e.into_inner());
        p.samples.extend(pcm.iter().map(|s| f32::from(*s) / 32768.));
    }

    /// Stop reading: drop what is queued, playing, or still on its way.
    fn stop_speech(&mut self, _cx: &mut Cx) {
        self.speech.clear();
        self.speech_run += 1;
        let mut p = self.playback.lock().unwrap_or_else(|e| e.into_inner());
        p.samples.clear();
    }

    fn toggle_speak(&mut self, cx: &mut Cx) {
        self.speak_on = !self.speak_on;
        if !self.speak_on {
            self.stop_speech(cx);
        }
        let (fill, ink) = if self.speak_on {
            (
                vec4(0.537, 0.706, 0.980, 1.0),
                vec4(0.118, 0.118, 0.180, 1.0),
            )
        } else {
            (
                vec4(0.192, 0.196, 0.267, 1.0),
                vec4(0.651, 0.678, 0.784, 1.0),
            )
        };
        self.ui
            .button(ids!(speak))
            .apply_over(cx, live! { draw_bg: { fill: (fill), ink: (ink) } });
        self.ui.redraw(cx);
    }

    fn toggle_mic(&mut self, cx: &mut Cx) {
        // Do not record the app's own voice.
        self.stop_speech(cx);
        let mut rec = self.recording.lock().unwrap_or_else(|e| e.into_inner());
        if !rec.on {
            drop(rec);
            // The answer (`PermissionResult`) starts the recording.
            cx.request_permission(Permission::AudioInput);
            return;
        }
        rec.on = false;
        let pcm = to_pcm16k(&rec.samples, rec.rate);
        rec.samples = Vec::new();
        drop(rec);
        cx.use_audio_inputs(&[]);
        // Under a quarter of a second is a slip of the thumb, not speech.
        if pcm.len() < 4_000 {
            self.mic_look(cx, Mic::Idle);
            return;
        }
        self.mic_look(cx, Mic::Busy);
        self.request(Request::Transcribe { pcm }, Pending::Transcribe);
    }

    fn start_recording(&mut self, cx: &mut Cx) {
        if !self.mic_started {
            self.mic_started = true;
            let recording = self.recording.clone();
            cx.audio_input(0, move |info, buffer| {
                let mut rec = recording.lock().unwrap_or_else(|e| e.into_inner());
                // Stop gathering at the server's limit; the user still has to press stop.
                let full = rec.samples.len() as f64
                    >= info.sample_rate / 16_000. * MAX_TRANSCRIBE_SAMPLES as f64;
                if rec.on && !full && buffer.channel_count() > 0 {
                    rec.rate = info.sample_rate;
                    rec.samples.extend_from_slice(buffer.channel(0));
                }
            });
        }
        {
            let mut rec = self.recording.lock().unwrap_or_else(|e| e.into_inner());
            rec.on = true;
            rec.samples.clear();
        }
        cx.use_audio_inputs(&self.mic_inputs);
        self.mic_look(cx, Mic::Recording);
        self.ui.redraw(cx);
    }
}

const NEW_TITLE: &str = "New thread";

impl MatchEvent for App {
    fn handle_startup(&mut self, cx: &mut Cx) {
        let saved = std::fs::read_to_string(pairing_file(cx))
            .ok()
            .and_then(|s| serde_json::from_str::<Pairing>(&s).ok());
        match saved {
            Some(p) => self.connect(cx, p),
            None => self.show(cx, Page::Pair),
        }
    }

    fn handle_video_inputs(&mut self, cx: &mut Cx, devices: &VideoInputsEvent) {
        // The back camera if the platform names one, at the smallest size a QR code reads
        // well at.
        let device = devices
            .descs
            .iter()
            .find(|d| d.name == "Back Camera")
            .or(devices.descs.first());
        self.camera = device.and_then(|d| {
            let formats = d
                .formats
                .iter()
                .filter(|f| f.pixel_format == VideoPixelFormat::YUV420);
            let big_enough = formats
                .clone()
                .filter(|f| f.width >= 640 && f.height >= 480);
            big_enough
                .min_by_key(|f| f.width * f.height)
                .or_else(|| formats.max_by_key(|f| f.width * f.height))
                .map(|f| (d.input_id, f.format_id))
        });
        if self.scanning.load(Ordering::Relaxed) {
            match self.camera {
                Some(camera) => cx.use_video_input(&[camera]),
                None => {
                    self.stop_scan(cx);
                    let note = "No camera that Bunshn can read. Paste the link instead.";
                    self.ui.label(ids!(pair_error)).set_text(cx, note);
                }
            }
        }
    }

    fn handle_audio_devices(&mut self, cx: &mut Cx, devices: &AudioDevicesEvent) {
        self.mic_inputs = devices.default_input();
        self.speaker_outputs = devices.default_output();
        if self.speaker_started {
            cx.use_audio_outputs(&self.speaker_outputs);
        }
        // The device list can arrive after the first press of the mic button.
        if self.recording.lock().unwrap_or_else(|e| e.into_inner()).on {
            cx.use_audio_inputs(&self.mic_inputs);
        }
    }

    fn handle_actions(&mut self, cx: &mut Cx, actions: &Actions) {
        for action in actions {
            if let Some(msg) = action.downcast_ref::<NetMsg>() {
                self.net_msg(cx, msg);
            }
            if let Some(DiagramDone(src, image)) = action.downcast_ref() {
                // Only if it is still wanted: the thread may have been closed meanwhile.
                if let Some(slot) = self.state.diagrams.get_mut(src) {
                    *slot = image.clone();
                    self.ui.redraw(cx);
                }
            }
        }

        for action in actions {
            match action.downcast_ref::<Scan>() {
                Some(_) if !self.scanning.load(Ordering::Relaxed) => {}
                Some(Scan::Code(text)) => self.pair(cx, text),
                Some(Scan::Frame(px, w, h)) => {
                    let data = std::mem::take(&mut *px.lock().unwrap_or_else(|e| e.into_inner()));
                    let texture = Texture::new_with_format(
                        cx,
                        TextureFormat::VecBGRAu8_32 {
                            width: *w,
                            height: *h,
                            data: Some(data),
                            updated: TextureUpdated::Full,
                        },
                    );
                    let view = self.ui.image(ids!(scan_view));
                    view.set_texture(cx, Some(texture));
                    view.set_visible(cx, true);
                    self.ui.redraw(cx);
                }
                None => {}
            }
        }
        if self.ui.button(ids!(scan_button)).clicked(actions) {
            self.toggle_scan(cx);
        }
        if self.ui.button(ids!(pair_button)).clicked(actions) {
            let text = self.ui.text_input(ids!(pair_input)).text();
            self.pair(cx, &text);
        }
        if self.ui.button(ids!(unpair)).clicked(actions) {
            let _ = std::fs::remove_file(pairing_file(cx));
            self.net = None;
            self.pending.clear();
            self.show(cx, Page::Pair);
        }

        let list = self.ui.portal_list(ids!(thread_list.list));
        for (id, item) in list.items_with_actions(actions) {
            match self.state.list.get(id) {
                Some(ListRow::Thread(i))
                    if item
                        .as_view()
                        .finger_up(actions)
                        .is_some_and(|f| f.was_tap()) =>
                {
                    let thread = self.state.threads[*i].id.clone();
                    self.open_thread(cx, thread);
                }
                Some(ListRow::Project(_)) if item.button(ids!(new_thread)).clicked(actions) => {
                    // The next row is this project's newest thread: start the new one like it.
                    if let Some(ListRow::Thread(i)) = self.state.list.get(id + 1) {
                        let like = &self.state.threads[*i];
                        let req = Request::CreateThread {
                            project_id: like.project_id.clone(),
                            title: NEW_TITLE.to_owned(),
                            provider: like.provider,
                            model: like.model.clone(),
                            permission_mode: like.permission_mode,
                        };
                        self.request(req, Pending::NewThread);
                    }
                }
                _ => {}
            }
        }

        if self.ui.button(ids!(speak)).clicked(actions) {
            self.toggle_speak(cx);
        }
        if self.ui.button(ids!(back)).clicked(actions) {
            self.stop_speech(cx);
            self.close_thread(cx);
        }
        if self.ui.button(ids!(send)).clicked(actions) {
            self.send_prompt(cx);
        }
        if self.ui.button(ids!(stop)).clicked(actions)
            && let Some(thread_id) = self.state.open.clone()
        {
            self.request(Request::Interrupt { thread_id }, Pending::Other);
        }
        if self.ui.button(ids!(mic)).clicked(actions) {
            self.toggle_mic(cx);
        }

        let timeline = self.ui.portal_list(ids!(timeline.list));
        for (id, item) in timeline.items_with_actions(actions) {
            let Some(Row::Approval { id: approval, .. }) = self.state.rows.get(id) else {
                continue;
            };
            let decision = if item.button(ids!(allow)).clicked(actions) {
                ApprovalDecision::AllowOnce
            } else if item.button(ids!(deny)).clicked(actions) {
                ApprovalDecision::Deny
            } else {
                continue;
            };
            let req = Request::AnswerApproval {
                approval_id: approval.clone(),
                decision,
                message: None,
            };
            self.request(req, Pending::Other);
            // The tap stopped the list following its end; follow again to show what comes next.
            timeline.set_tail_range(true);
        }
    }
}

impl AppMain for App {
    fn handle_event(&mut self, cx: &mut Cx, event: &Event) {
        // Back (Android's button or gesture) leaves the chat before it leaves the app.
        if self.state.open.is_some() && event.back_pressed() {
            self.close_thread(cx);
        }
        if let Event::PermissionResult(r) = event
            && r.permission == Permission::AudioInput
        {
            match r.status {
                PermissionStatus::Granted => self.start_recording(cx),
                _ => self.error(cx, "Bunshn needs the microphone permission to dictate."),
            }
        }
        self.match_event(cx, event);
        self.ui
            .handle_event(cx, event, &mut Scope::with_data(&mut self.state));
    }
}
