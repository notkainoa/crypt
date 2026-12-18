//! What a person chose: a preset plus their changes to it, and the appearance. Stored as that,
//! never as a resolved layout, so a preset that improves reaches everyone who didn't change it.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::views::{Density, PresetChanges, PresetId, ReaderPosition, View};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    /// Follows the system's light or dark setting.
    #[default]
    System,
    Light,
    Dark,
}

impl Appearance {
    pub const ALL: [Appearance; 3] = [Appearance::System, Appearance::Light, Appearance::Dark];

    pub fn name(self) -> &'static str {
        match self {
            Appearance::System => "System",
            Appearance::Light => "Light",
            Appearance::Dark => "Dark",
        }
    }

    /// Whether to draw dark, given the system's setting.
    pub fn dark(self, system_dark: bool) -> bool {
        match self {
            Appearance::System => system_dark,
            Appearance::Light => false,
            Appearance::Dark => true,
        }
    }
}

/// What the Dock badge counts (Superhuman's choices: high priority unread, unread, off).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Badge {
    /// Important's unread conversations: the number its tab and the menu bar item show. The default.
    #[default]
    Important,
    /// Every inbox's unread conversations.
    #[serde(rename = "all_unread")]
    All,
    Off,
}

impl Badge {
    pub fn from_flags(enabled: bool, all: bool) -> Self {
        match (enabled, all) {
            (false, _) => Badge::Off,
            (true, true) => Badge::All,
            (true, false) => Badge::Important,
        }
    }

    pub const ALL: [Badge; 3] = [Badge::Important, Badge::All, Badge::Off];

    pub fn name(self) -> &'static str {
        match self {
            Badge::Important => "Important",
            Badge::All => "All unread",
            Badge::Off => "Off",
        }
    }
}

/// The colour that marks unread mail, keyboard focus and selected text. Each has its own tuning
/// for light and dark in the client; `Ink` is the neutral one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Accent {
    #[default]
    Indigo,
    Blue,
    Teal,
    Green,
    Amber,
    Vermilion,
    Rose,
    Violet,
    Ink,
}

impl Accent {
    pub const ALL: [Accent; 9] =
        [Accent::Indigo, Accent::Blue, Accent::Teal, Accent::Green, Accent::Amber, Accent::Vermilion, Accent::Rose, Accent::Violet, Accent::Ink];

    pub fn name(self) -> &'static str {
        match self {
            Accent::Indigo => "Indigo",
            Accent::Blue => "Blue",
            Accent::Teal => "Teal",
            Accent::Green => "Green",
            Accent::Amber => "Amber",
            Accent::Vermilion => "Vermilion",
            Accent::Rose => "Rose",
            Accent::Violet => "Violet",
            Accent::Ink => "Ink",
        }
    }
}

/// The built-in themes: surfaces, greys and an accent tuned together, each in light and dark (the
/// client has the numbers). A person's own theme files extend one of them (`crate::themes`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Theme {
    /// Cool slate greys and a sky blue.
    #[serde(rename = "slate")]
    Slate,
    /// OpenCode's own neutral greys and blue: the default.
    #[default]
    #[serde(rename = "opencode")]
    OpenCode,
    /// Warm linen/cream paper light and warm espresso/charcoal dark.
    #[serde(rename = "paper")]
    Paper,
    /// Pure crisp monochrome light and true OLED pitch-black dark.
    #[serde(rename = "midnight")]
    Midnight,
    /// Catppuccin Latte light and Catppuccin Mocha dark.
    #[serde(rename = "catppuccin")]
    Catppuccin,
    /// Crisp arctic snow light and frosty Nord Polar Night dark.
    #[serde(rename = "nord")]
    Nord,
    /// Rosé Pine Dawn light and muted Rosé Pine editorial dark.
    #[serde(rename = "rose-pine")]
    RosePine,
    /// Cool daylight light and deep Tokyo Night navy dark.
    #[serde(rename = "tokyo-night")]
    TokyoNight,
    /// Warm cream light and warm retro Gruvbox dark.
    #[serde(rename = "gruvbox")]
    Gruvbox,
}

impl Theme {
    pub const ALL: [Theme; 9] = [
        Theme::OpenCode,
        Theme::Slate,
        Theme::Paper,
        Theme::Midnight,
        Theme::Catppuccin,
        Theme::Nord,
        Theme::RosePine,
        Theme::TokyoNight,
        Theme::Gruvbox,
    ];

    /// Its id in settings, files and controls.
    pub fn id(self) -> &'static str {
        match self {
            Theme::Slate => "slate",
            Theme::OpenCode => "opencode",
            Theme::Paper => "paper",
            Theme::Midnight => "midnight",
            Theme::Catppuccin => "catppuccin",
            Theme::Nord => "nord",
            Theme::RosePine => "rose-pine",
            Theme::TokyoNight => "tokyo-night",
            Theme::Gruvbox => "gruvbox",
        }
    }

    pub fn from_id(id: &str) -> Option<Theme> {
        Theme::ALL.into_iter().find(|t| t.id() == id)
    }

    pub fn name(self) -> &'static str {
        match self {
            Theme::Slate => "Slate",
            Theme::OpenCode => "OpenCode",
            Theme::Paper => "Paper",
            Theme::Midnight => "Midnight",
            Theme::Catppuccin => "Catppuccin",
            Theme::Nord => "Nord",
            Theme::RosePine => "Rosé Pine",
            Theme::TokyoNight => "Tokyo Night",
            Theme::Gruvbox => "Gruvbox",
        }
    }

    /// The accent the theme comes with.
    pub fn accent(self) -> Accent {
        match self {
            Theme::Slate | Theme::OpenCode => Accent::Blue,
            Theme::Paper => Accent::Amber,
            Theme::Midnight => Accent::Ink,
            Theme::Catppuccin => Accent::Violet,
            Theme::Nord => Accent::Teal,
            Theme::RosePine => Accent::Rose,
            Theme::TokyoNight => Accent::Indigo,
            Theme::Gruvbox => Accent::Vermilion,
        }
    }
}

/// The theme chosen: a built-in's id, or a user theme's (its file's name without `.json`). One
/// that names a file no longer there reads as the default until it's back.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ThemeId(pub String);

impl Default for ThemeId {
    fn default() -> Self {
        ThemeId::of(Theme::default())
    }
}

impl ThemeId {
    pub fn of(t: Theme) -> ThemeId {
        ThemeId(t.id().to_owned())
    }
    /// The built-in it names, if it names one.
    pub fn built_in(&self) -> Option<Theme> {
        Theme::from_id(&self.0)
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// How large everything is drawn: type, rows and controls together.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TextSize {
    Smaller,
    #[default]
    Default,
    Larger,
    Largest,
}

impl TextSize {
    pub const ALL: [TextSize; 4] = [TextSize::Smaller, TextSize::Default, TextSize::Larger, TextSize::Largest];

    /// The scale, 1 at the default size.
    pub fn scale(self) -> f32 {
        match self {
            TextSize::Smaller => 0.9,
            TextSize::Default => 1.0,
            TextSize::Larger => 1.1,
            TextSize::Largest => 1.25,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            TextSize::Smaller => "90%",
            TextSize::Default => "100%",
            TextSize::Larger => "110%",
            TextSize::Largest => "125%",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default = "version")]
    pub version: u32,
    /// A layout no longer offered (Classic, List, Triage), saved by an earlier build, reads as
    /// Column: nobody lands in a layout they can't choose or leave.
    #[serde(default, deserialize_with = "offered_preset")]
    pub preset: PresetId,
    /// The person's changes, per preset; a preset they never changed has no entry.
    #[serde(default)]
    pub changes: BTreeMap<PresetId, PresetChanges>,
    #[serde(default)]
    pub appearance: Appearance,
    /// The colours; a profile from before themes has none stored, and reads as the default
    /// (`adopt_themes`).
    #[serde(default)]
    pub theme: ThemeId,
    #[serde(default = "theme_accent")]
    pub accent: Accent,
    #[serde(default)]
    pub text_size: TextSize,
    /// The composer marks misspelled words (the system's checker); on unless turned off.
    #[serde(default = "on")]
    pub spellcheck: bool,
    /// A signature per send-as address (lowercased), put under what's written.
    #[serde(default)]
    pub signatures: BTreeMap<String, Signature>,
    /// Load remote images in formatted mail automatically (trackers, Spam and suspicious mail
    /// stay blocked); on by default.
    #[serde(default = "on")]
    pub auto_images: bool,
    /// Senders (addresses, lowercased) whose pictures show without asking when `auto_images` is off.
    #[serde(default)]
    pub trusted_senders: std::collections::BTreeSet<String>,
    /// Saved replies, put in a message with ";" and their name, or from ⌘K (the app's snippets.rs).
    #[serde(default)]
    pub snippets: Vec<Snippet>,
    /// The morning brief's line over the inbox ("Since last night: …"); off unless turned on. A
    /// profile from before it was a choice has none stored, and reads as off.
    #[serde(default)]
    pub morning_brief: bool,
    /// How a conversation between people reads: as turns (each person's own words under their
    /// face and name) or as the classic stack of messages. Turns unless chosen otherwise.
    #[serde(default)]
    pub reader: ReaderStyle,
    /// People's pictures from the Mac's Contacts beside their names (macOS asks once, when it's
    /// turned on); off by default.
    #[serde(default)]
    pub contact_pictures: bool,
    /// People's pictures from Gravatar (it's told whose mail is read); off by default.
    #[serde(default)]
    pub gravatar: bool,
    /// How a conversation opens and closes (kept for backward-compatible config deserialization).
    #[serde(default)]
    pub open_motion: OpenMotion,
    /// Minimize slide, fold, and fade transitions across the app (combined with OS Reduce Motion).
    #[serde(default)]
    pub reduce_motion: bool,
    /// Automatically archive sign-in / 2FA code and magic-link emails once they expire; on by default.
    #[serde(default = "on", alias = "auto_archive_expired_signin")]
    pub auto_archive_signin_codes: bool,
    /// How the window lays out the list and a conversation: Zen (the default) or Split.
    #[serde(default)]
    pub view_layout: ViewLayout,
    /// Split view's list column, in points (`SPLIT_WIDTH_MIN..=SPLIT_WIDTH_MAX`).
    #[serde(default = "split_width", deserialize_with = "clamped_split_width")]
    pub split_width: u16,
    /// Aplos: how a conversation opens in the reader (Summary, Full, or Smart picks per thread).
    #[serde(default)]
    pub thread_read_mode: ThreadReadMode,
    /// Aplos: a one-line AI summary on inbox rows where triage wrote one; on by default.
    #[serde(default = "on")]
    pub ai_row_summaries: bool,
    /// Aplos: up to two suggested action pills on inbox rows; on by default.
    #[serde(default = "on")]
    pub ai_row_actions: bool,
    /// Aplos: AI triage sorts Home into Needs you / Updates / New people / Waiting on and files
    /// the rest into the sidebar buckets; on by default (off: deterministic filing only).
    #[serde(default = "on")]
    pub ai_home_sorting: bool,
}

/// How the reader opens a conversation (Settings › AI › Reading). `Smart`, the default, opens
/// dense or structured threads (receipts, shipping, long back-and-forths) in Summary and short
/// human mail (under `SHORT_HUMAN_CHARS`), New people and Newsletters in Full.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadReadMode {
    #[default]
    Smart,
    Summary,
    Full,
}

/// Short human mail (fewer visible characters than this) is never summarized: it reads in Full.
pub const SHORT_HUMAN_CHARS: usize = 300;

impl ThreadReadMode {
    pub const ALL: [ThreadReadMode; 3] = [ThreadReadMode::Smart, ThreadReadMode::Summary, ThreadReadMode::Full];

    pub fn name(self) -> &'static str {
        match self {
            ThreadReadMode::Smart => "Smart",
            ThreadReadMode::Summary => "Summary",
            ThreadReadMode::Full => "Full",
        }
    }

    /// Whether a thread opens in Summary. `has_summary`: triage wrote a reader summary;
    /// `human_chars`: the newest human message's visible length (None: machine mail);
    /// `full_first`: a New people thread or a Newsletter, which always open in Full under Smart.
    pub fn opens_in_summary(self, has_summary: bool, human_chars: Option<usize>, full_first: bool) -> bool {
        if !has_summary {
            return false;
        }
        match self {
            ThreadReadMode::Summary => true,
            ThreadReadMode::Full => false,
            ThreadReadMode::Smart => !full_first && human_chars.is_none_or(|n| n >= SHORT_HUMAN_CHARS),
        }
    }
}

/// How the window lays out the list and a conversation (Settings › Appearance › View).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ViewLayout {
    /// The list takes the whole window, and an open conversation takes the list's place.
    #[default]
    Zen,
    /// The list keeps a column at the window's start and the conversation reads beside it. A
    /// window narrower than `SPLIT_FROM` lays out as Zen until it's wide again.
    Split,
}

impl ViewLayout {
    pub const ALL: [ViewLayout; 2] = [ViewLayout::Zen, ViewLayout::Split];

    pub fn name(self) -> &'static str {
        match self {
            ViewLayout::Zen => "Zen",
            ViewLayout::Split => "Split",
        }
    }

    /// The other one, for the key and the band's button that switch between them.
    pub fn other(self) -> ViewLayout {
        match self {
            ViewLayout::Zen => ViewLayout::Split,
            ViewLayout::Split => ViewLayout::Zen,
        }
    }
}

/// Split view's list column: its width as it comes, and the least and most a drag gives it.
pub const SPLIT_WIDTH: u16 = 360;
pub const SPLIT_WIDTH_MIN: u16 = 300;
pub const SPLIT_WIDTH_MAX: u16 = 480;
/// The window width Split view starts at: narrower, the window lays out as Zen.
pub const SPLIT_FROM: f32 = 960.0;

fn split_width() -> u16 {
    SPLIT_WIDTH
}

fn clamped_split_width<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u16, D::Error> {
    Ok(u16::deserialize(d)?.clamp(SPLIT_WIDTH_MIN, SPLIT_WIDTH_MAX))
}

/// How a conversation opens and closes (Settings › Appearance › Opening a conversation). Reduce
/// Motion makes it Instant whatever is chosen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OpenMotion {
    /// The conversation takes the list's place in one frame, and the list takes it back the
    /// same way.
    #[default]
    Instant,
    /// The list fades out as the conversation fades in, in place; going back, the conversation
    /// fades away, then the rows slot up into their places.
    Crossfade,
}

impl OpenMotion {
    pub const ALL: [OpenMotion; 2] = [OpenMotion::Instant, OpenMotion::Crossfade];

    pub fn name(self) -> &'static str {
        match self {
            OpenMotion::Instant => "Instant",
            OpenMotion::Crossfade => "Crossfade",
        }
    }
}

/// How a conversation between people reads (Settings › Inbox › Conversations).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReaderStyle {
    /// Each person's own words under their face and name, a run from one person as one turn.
    Turns,
    /// Every message with its header, earlier ones folded to a line: the default.
    #[default]
    Classic,
}

/// A saved reply: its name, as typed after ";", and what it says ({first name} and {name} are
/// the person written to).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Snippet {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub text: String,
}

/// A signature's text; the conventional "-- " line always goes above it. (A "dashes" field
/// in settings saved by round 5 is ignored.)
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Signature {
    #[serde(default)]
    pub text: String,
    /// Gmail's own signature for the address was offered as its starting text (once: an emptied
    /// signature stays empty).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gmail_offered: bool,
}

impl Signature {
    /// What goes under the person's words: a blank line, "-- ", the text. Empty with no text.
    pub fn block(&self) -> String {
        let t = self.text.trim_end();
        if t.trim().is_empty() { String::new() } else { format!("\n\n-- \n{t}") }
    }
}

fn on() -> bool {
    true
}

fn offered_preset<'de, D: serde::Deserializer<'de>>(d: D) -> Result<PresetId, D::Error> {
    Ok(match PresetId::deserialize(d)? {
        PresetId::Classic | PresetId::List | PresetId::Triage => PresetId::Column,
        p => p,
    })
}

fn version() -> u32 {
    1
}

/// The default theme's accent: the accent of a profile that never chose one.
fn theme_accent() -> Accent {
    Theme::default().accent()
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            version: version(),
            preset: PresetId::default(),
            changes: BTreeMap::new(),
            appearance: Appearance::default(),
            theme: ThemeId::default(),
            accent: theme_accent(),
            text_size: TextSize::default(),
            spellcheck: true,
            signatures: BTreeMap::new(),
            auto_images: true,
            trusted_senders: std::collections::BTreeSet::new(),
            snippets: Vec::new(),
            morning_brief: false,
            reader: ReaderStyle::Classic,
            contact_pictures: false,
            gravatar: false,
            open_motion: OpenMotion::Instant,
            reduce_motion: false,
            auto_archive_signin_codes: true,
            view_layout: ViewLayout::Zen,
            split_width: SPLIT_WIDTH,
            thread_read_mode: ThreadReadMode::Smart,
            ai_row_summaries: true,
            ai_row_actions: true,
            ai_home_sorting: true,
        }
    }
}

impl Settings {
    /// The signature for a send-as address, if it has one with text.
    pub fn signature(&self, address: &str) -> Option<&Signature> {
        self.signatures.get(&address.trim().to_lowercase()).filter(|s| !s.text.trim().is_empty())
    }

    /// Whether expired sign-in codes and magic login links are automatically archived.
    pub fn auto_archive_expired_signin(&self) -> bool {
        self.auto_archive_signin_codes
    }

    /// Sets an address's signature; an empty one goes.
    pub fn set_signature(&mut self, address: &str, s: Signature) {
        let key = address.trim().to_lowercase();
        if s == Signature::default() {
            self.signatures.remove(&key);
        } else {
            self.signatures.insert(key, s);
        }
    }

    /// Sets Split view's list column, held to what a drag may give it.
    pub fn set_split_width(&mut self, points: u16) {
        self.split_width = points.clamp(SPLIT_WIDTH_MIN, SPLIT_WIDTH_MAX);
    }

    pub fn view(&self) -> View {
        View::resolve(self.preset, self.changes.get(&self.preset))
    }

    /// No changes to the current preset.
    pub fn is_preset_default(&self) -> bool {
        !self.changes.contains_key(&self.preset)
    }

    /// The appearance as it comes: following the system, in the default theme with its accent,
    /// the default text size and the layout's own density.
    pub fn is_appearance_default(&self) -> bool {
        self.appearance == Appearance::default()
            && self.theme == ThemeId::default()
            && self.accent == theme_accent()
            && self.text_size == TextSize::default()
            && !self.reduce_motion
            && self.changes.get(&self.preset).is_none_or(|c| c.density.is_none())
    }

    /// Picks a theme, and the accent it comes with (a built-in's own, or the one its file names).
    pub fn set_theme(&mut self, theme: ThemeId, accent: Accent) {
        self.theme = theme;
        self.accent = accent;
    }

    /// Settings saved before themes (no `theme` kept): they open in the default theme, and the old
    /// default accent (Indigo) moves to the theme's own. An accent the person chose stays.
    pub fn adopt_themes(&mut self) {
        self.theme = ThemeId::default();
        if self.accent == Accent::Indigo {
            self.accent = theme_accent();
        }
    }

    /// Puts the appearance back: mode, theme and its accent, text size, and the layout's density.
    pub fn reset_appearance(&mut self) {
        self.appearance = Appearance::default();
        self.theme = ThemeId::default();
        self.accent = theme_accent();
        self.text_size = TextSize::default();
        self.reduce_motion = false;
        self.change(|c| c.density = None);
    }

    /// Changes the current preset, keeping only what differs from it so the diff stays minimal.
    fn change(&mut self, f: impl FnOnce(&mut PresetChanges)) {
        let spec = self.preset.spec();
        let mut c = self.changes.get(&self.preset).copied().unwrap_or_default();
        f(&mut c);
        if c.density == Some(spec.density) {
            c.density = None;
        }
        if c.reader == Some(spec.reader) || c.reader.is_some_and(|r| !spec.readers.contains(&r)) {
            c.reader = None;
        }
        if c.navigator == Some(spec.navigator) {
            c.navigator = None;
        }
        if c.is_empty() {
            self.changes.remove(&self.preset);
        } else {
            self.changes.insert(self.preset, c);
        }
    }

    pub fn set_density(&mut self, d: Density) {
        self.change(|c| c.density = Some(d));
    }

    pub fn set_reader(&mut self, r: ReaderPosition) {
        self.change(|c| c.reader = Some(r));
    }

    pub fn set_navigator(&mut self, on: bool) {
        self.change(|c| c.navigator = Some(on));
    }

    pub fn reset_preset(&mut self) {
        self.changes.remove(&self.preset);
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod aplos_tests {
    use super::*;

    #[test]
    fn older_settings_read_with_aplos_defaults() {
        let s: Settings = serde_json::from_str(r#"{"version":1,"preset":"column"}"#).expect("old settings parse");
        assert_eq!(s.thread_read_mode, ThreadReadMode::Smart);
        assert!(s.ai_row_summaries && s.ai_row_actions && s.ai_home_sorting);
        assert!(s.auto_archive_signin_codes && s.auto_archive_expired_signin());
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s).expect("ser")).expect("de");
        assert_eq!(back, s);

        let off: Settings = serde_json::from_str(r#"{"version":1,"preset":"column","auto_archive_signin_codes":false}"#).expect("explicit false");
        assert!(!off.auto_archive_signin_codes && !off.auto_archive_expired_signin());

        let alias: Settings = serde_json::from_str(r#"{"version":1,"preset":"column","auto_archive_expired_signin":false}"#).expect("alias false");
        assert!(!alias.auto_archive_signin_codes && !alias.auto_archive_expired_signin());
    }

    #[test]
    fn built_in_themes_round_trip_with_opencode_default() {
        assert_eq!(Theme::default(), Theme::OpenCode);
        assert_eq!(Theme::ALL.len(), 9);
        for theme in Theme::ALL {
            assert_eq!(Theme::from_id(theme.id()), Some(theme));
            let encoded = serde_json::to_string(&theme).expect("serialize theme");
            assert_eq!(encoded, format!("\"{}\"", theme.id()));
            let decoded: Theme = serde_json::from_str(&encoded).expect("deserialize theme");
            assert_eq!(decoded, theme);
        }
    }

    #[test]
    fn reduce_motion_defaults_off_and_preserves_legacy_open_motion_json() {
        let legacy: Settings = serde_json::from_str(r#"{"version":1,"preset":"column","open_motion":"crossfade"}"#)
            .expect("legacy open_motion parses cleanly");
        assert!(!legacy.reduce_motion);
        assert_eq!(legacy.open_motion, OpenMotion::Crossfade);
        assert!(legacy.is_appearance_default());

        let mut reduced: Settings = serde_json::from_str(r#"{"version":1,"preset":"column","reduce_motion":true}"#)
            .expect("reduce_motion parses");
        assert!(reduced.reduce_motion);
        assert!(!reduced.is_appearance_default());
        reduced.reset_appearance();
        assert!(!reduced.reduce_motion);
        assert!(reduced.is_appearance_default());
    }

    #[test]
    fn read_mode_smart_rules() {
        let smart = ThreadReadMode::Smart;
        assert!(!smart.opens_in_summary(false, None, false), "no summary, no Summary");
        assert!(smart.opens_in_summary(true, None, false), "machine mail with a summary");
        assert!(!smart.opens_in_summary(true, Some(120), false), "short human mail reads in full");
        assert!(smart.opens_in_summary(true, Some(SHORT_HUMAN_CHARS), false));
        assert!(!smart.opens_in_summary(true, None, true), "new people and newsletters read in full");
        assert!(ThreadReadMode::Summary.opens_in_summary(true, Some(10), true));
        assert!(!ThreadReadMode::Full.opens_in_summary(true, None, false));
        let m: ThreadReadMode = serde_json::from_str("\"summary\"").expect("slug");
        assert_eq!(m, ThreadReadMode::Summary);
    }
}
