//! The person's desktop choices, as named controls: how Crypt looks, which new mail notifies,
//! how the inbox opens and what's saved to write with. Each has a `get_` and a `set_`; the
//! values live in the profile's desktop choices (`desktop_preferences`), which the app and this
//! service share, and a set replaces only its own key.

use inbox_core::settings::{Badge, Theme};
use inbox_core::themes::{ID_PATTERN, NAME_LIMIT, Token};
use serde_json::{Value, json};

use super::catalog::{Action, Spec, object};
use super::Tier;

/// The most signatures, saved replies and splits one profile takes, and the longest words in
/// them: bounds on what the desktop choices may hold. The app cuts a new split's name at 24
/// characters and the engine reads a split's search up to 1,024, so these leave room for a name
/// or search typed or renamed past those.
const SIGNATURES: usize = 256;
const SNIPPETS: usize = 1_000;
const SPLITS: usize = 256;
const SNIPPET_NAME: usize = 256;
const SPLIT_NAME: usize = 256;
const SPLIT_QUERY: usize = 8_192;
/// The longest a signature's or a saved reply's text may be.
const TEXT: usize = 200_000;

pub(super) fn commands() -> Vec<Spec> {
    vec![
        Spec {
            group: "General",
            name: "get_notify",
            description: "Which new inbox mail posts a notification.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Preference { key: "notify", default: json!("People"), write: false },
        },
        Spec {
            group: "General",
            name: "set_notify",
            description: "Sets which new inbox mail posts a notification.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(
                json!({
                    "value": {
                        "type": "string",
                        "enum": ["All", "People", "Watched", "Off"],
                        "description": "\"All\" is non-bulk mail; \"People\" is important mail from people; \"Watched\" notifies only for watched threads; \"Off\" mutes all of them."
                    }
                }),
                &["value"],
            ),
            action: Action::Preference { key: "notify", default: json!("People"), write: true },
        },
        Spec {
            group: "General",
            name: "get_badge",
            description: "What the Dock badge counts: Important, All unread, or Off.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Preference { key: "badge", default: json!(Badge::default()), write: false },
        },
        Spec {
            group: "General",
            name: "set_badge",
            description: "Sets the Dock badge to Important, All unread, or Off.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({"value": {"type": "string", "enum": Badge::ALL}}), &["value"]),
            action: Action::Preference { key: "badge", default: json!(Badge::default()), write: true },
        },
        Spec {
            group: "Inbox",
            name: "get_auto_archive_signin_codes",
            description: "Whether expired sign-in / 2FA code and magic login link emails are automatically archived.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Preference { key: "auto_archive_signin_codes", default: json!(true), write: false },
        },
        Spec {
            group: "Inbox",
            name: "set_auto_archive_signin_codes",
            description: "Turns automatic archiving of expired sign-in / 2FA code and magic login link emails on or off.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({"value": {"type": "boolean"}}), &["value"]),
            action: Action::Preference { key: "auto_archive_signin_codes", default: json!(true), write: true },
        },
        Spec {
            group: "Inbox",
            name: "get_auto_images",
            description: "Whether pictures in mail load by themselves (trackers, Spam and suspicious mail stay blocked).",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Preference { key: "auto_images", default: json!(true), write: false },
        },
        Spec {
            group: "Inbox",
            name: "set_auto_images",
            description: "Turns loading pictures in mail by themselves on or off.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({"value": {"type": "boolean"}}), &["value"]),
            action: Action::Preference { key: "auto_images", default: json!(true), write: true },
        },
        Spec {
            group: "Inbox",
            name: "get_row_buttons",
            description: "Whether a row shows what its mail asks for as buttons, such as Reply or Pay.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Preference { key: "ai_row_actions", default: json!(true), write: false },
        },
        Spec {
            group: "Inbox",
            name: "set_row_buttons",
            description: "Turns the buttons on rows on or off.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({"value": {"type": "boolean"}}), &["value"]),
            action: Action::Preference { key: "ai_row_actions", default: json!(true), write: true },
        },
        Spec {
            group: "Inbox",
            name: "get_inbox_tabs",
            description: "Whether the inbox is in tabs (Needs you, Updates, New people, Waiting on, Sign-ins). Bundles hide them.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Preference { key: "ai_home_sorting", default: json!(true), write: false },
        },
        Spec {
            group: "Inbox",
            name: "set_inbox_tabs",
            description: "Puts the inbox in tabs, or in one list. Bundles hide the tabs: set_bundles turns those off.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({"value": {"type": "boolean"}}), &["value"]),
            action: Action::Preference { key: "ai_home_sorting", default: json!(true), write: true },
        },
        Spec {
            group: "General",
            name: "get_keybindings_preset",
            description: "Which keyboard shortcut preset is active: superhuman or gmail.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Preference { key: "keybindings_preset", default: json!("superhuman"), write: false },
        },
        Spec {
            group: "General",
            name: "set_keybindings_preset",
            description: "Switches the active keyboard shortcut preset (superhuman or gmail) and updates keys.json.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({"value": {"type": "string", "enum": ["superhuman", "gmail"]}}), &["value"]),
            action: Action::Preference { key: "keybindings_preset", default: json!("superhuman"), write: true },
        },
        Spec {
            group: "General",
            name: "get_keybindings",
            description: "Reads the keyboard shortcut preset, per-command overrides, and resolved bindings from keys.json.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Keybindings { write: false },
        },
        Spec {
            group: "General",
            name: "set_keybindings",
            description: "Updates keyboard shortcut preset and/or per-command overrides in keys.json.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({
                "preset": { "type": "string", "pattern": "^(superhuman|gmail)$", "description": "Optional preset name: superhuman or gmail." },
                "overrides": {
                    "type": "object",
                    "maxProperties": 64,
                    "description": "Map of command id to list of portable shortcut strings (e.g. ['p'], ['cmd+shift+p']). Use null or omit to clear.",
                    "additionalProperties": {
                        "type": ["array", "null"],
                        "maxItems": 6,
                        "items": { "type": "string", "minLength": 1, "maxLength": 32 }
                    }
                },
                "reset": { "type": "boolean", "default": false, "description": "Clear all per-command overrides before applying new ones." }
            }), &[]),
            action: Action::Keybindings { write: true },
        },
        Spec {
            group: "General",
            name: "get_keep_running",
            description: "Whether the service (the engine and syncing) goes on after the app quits.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Preference { key: "keep_running", default: json!(true), write: false },
        },
        Spec {
            group: "General",
            name: "set_keep_running",
            description: "Sets whether the service (the engine and syncing) goes on after the app quits.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({"value": {"type": "boolean"}}), &["value"]),
            action: Action::Preference { key: "keep_running", default: json!(true), write: true },
        },
        Spec {
            group: "General",
            name: "get_spellcheck",
            description: "Whether the composer marks misspelled words with the system's checker.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Preference { key: "spellcheck", default: json!(true), write: false },
        },
        Spec {
            group: "General",
            name: "set_spellcheck",
            description: "Sets whether the composer marks misspelled words.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({"value": {"type": "boolean"}}), &["value"]),
            action: Action::Preference { key: "spellcheck", default: json!(true), write: true },
        },
        Spec {
            group: "Appearance",
            name: "get_appearance",
            description: "Light, dark, or the system's setting.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Preference { key: "appearance", default: json!("system"), write: false },
        },
        Spec {
            group: "Appearance",
            name: "set_appearance",
            description: "Sets the appearance.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(
                json!({
                    "value": {
                        "type": "string",
                        "enum": ["system", "light", "dark"],
                        "description": "\"system\" follows the system's light or dark setting; \"light\" or \"dark\" keeps one."
                    }
                }),
                &["value"],
            ),
            action: Action::Preference { key: "appearance", default: json!("system"), write: true },
        },
        Spec {
            group: "Appearance",
            name: "get_theme",
            description: "The app's colours: the id of a theme of surfaces, greys and an accent, in light and dark. A built-in (\"opencode\", \"soft\", \"avec\", or \"t3code\") or one of the person's own themes; list_themes lists them.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Preference { key: "theme", default: json!("opencode"), write: false },
        },
        Spec {
            group: "Appearance",
            name: "set_theme",
            description: "Sets the app's colours. Picking a theme also sets the accent it comes with; set_accent after it changes the accent alone.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(
                json!({
                    "value": {
                        "type": "string",
                        "pattern": ID_PATTERN,
                        "examples": Theme::ALL.map(Theme::id),
                        "description": "A theme's id from list_themes: \"opencode\" (the default), \"soft\", \"avec\", or \"t3code\", built in, or a user theme's (its file's name without .json). Picking a theme also sets the accent it comes with; set_accent after it changes the accent alone."
                    }
                }),
                &["value"],
            ),
            action: Action::Preference { key: "theme", default: json!("opencode"), write: true },
        },
        Spec {
            group: "Appearance",
            name: "list_themes",
            description: "The themes to pick from: the built-ins, then the person's own theme files in the themes folder, with the one chosen and what's wrong with any file that isn't listed.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Themes { install: false },
        },
        Spec {
            group: "Appearance",
            name: "install_theme",
            description: "Saves one of the person's own themes in the themes folder as <id>.json. It doesn't pick it: set_theme does. An existing theme is replaced only with replace true.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(
                json!({
                    "id": { "type": "string", "pattern": ID_PATTERN, "description": "The theme's id, its file's name without .json: lowercase letters, digits and dashes, not a built-in's id." },
                    "theme": theme_file_schema(),
                    "replace": { "type": "boolean", "default": false, "description": "Replace the theme already saved under this id." }
                }),
                &["id", "theme"],
            ),
            action: Action::Themes { install: true },
        },
        Spec {
            group: "Appearance",
            name: "get_accent",
            description: "The colour that marks unread mail, keyboard focus and selected text.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Preference { key: "accent", default: json!("blue"), write: false },
        },
        Spec {
            group: "Appearance",
            name: "set_accent",
            description: "Sets the colour that marks unread mail, keyboard focus and selected text.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(
                json!({
                    "value": {
                        "type": "string",
                        "enum": ["indigo", "blue", "teal", "green", "amber", "vermilion", "rose", "violet", "ink"]
                    }
                }),
                &["value"],
            ),
            action: Action::Preference { key: "accent", default: json!("blue"), write: true },
        },
        Spec {
            group: "Appearance",
            name: "get_text_size",
            description: "How large everything is drawn: type, rows and controls together.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Preference { key: "text_size", default: json!("default"), write: false },
        },
        Spec {
            group: "Appearance",
            name: "set_text_size",
            description: "Sets how large everything is drawn.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(
                json!({
                    "value": {
                        "type": "string",
                        "enum": ["smaller", "default", "larger", "largest"],
                        "description": "\"smaller\" is 90%, \"default\" 100%, \"larger\" 110%, \"largest\" 125%."
                    }
                }),
                &["value"],
            ),
            action: Action::Preference { key: "text_size", default: json!("default"), write: true },
        },
        Spec {
            group: "Inbox",
            name: "get_done_after_copy",
            description: "Whether sign-in code mail is marked done once its code is copied.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Preference { key: "done_after_copy", default: json!(false), write: false },
        },
        Spec {
            group: "Inbox",
            name: "set_done_after_copy",
            description: "Sets whether sign-in code mail is marked done once its code is copied.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({"value": {"type": "boolean"}}), &["value"]),
            action: Action::Preference { key: "done_after_copy", default: json!(false), write: true },
        },
        Spec {
            group: "Inbox",
            name: "get_fold_senders",
            description: "Whether several mails of one sender are folded into one row, in Updates and Other.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Preference { key: "fold_senders", default: json!(true), write: false },
        },
        Spec {
            group: "Inbox",
            name: "set_fold_senders",
            description: "Sets whether several mails of one sender are folded into one row, in Updates and Other.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({"value": {"type": "boolean"}}), &["value"]),
            action: Action::Preference { key: "fold_senders", default: json!(true), write: true },
        },
        Spec {
            group: "Inbox",
            name: "get_ai_row_summaries",
            description: "Whether a row leads with one line about the mail in place of its subject, where there is one.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Preference { key: "ai_row_summaries", default: json!(true), write: false },
        },
        Spec {
            group: "Inbox",
            name: "set_ai_row_summaries",
            description: "Sets whether a row leads with one line about the mail in place of its subject, where there is one.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({"value": {"type": "boolean"}}), &["value"]),
            action: Action::Preference { key: "ai_row_summaries", default: json!(true), write: true },
        },
        Spec {
            group: "General",
            name: "get_quiet_hours",
            description: "The hours in which new mail doesn't notify.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Preference { key: "quiet_hours", default: json!(inbox_core::QuietHours::default()), write: false },
        },
        Spec {
            group: "General",
            name: "set_quiet_hours",
            description: "Sets the hours in which new mail doesn't notify.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(
                json!({"value": {
                    "type": "object",
                    "properties": {
                        "enabled": {"type": "boolean"},
                        "start_min": {"type": "integer", "minimum": 0, "maximum": 1439, "description": "Minutes after midnight, local time."},
                        "end_min": {"type": "integer", "minimum": 0, "maximum": 1439, "description": "Minutes after midnight, local time."},
                        "days": {"type": "string", "enum": ["every_day", "weekdays", "weekends"]}
                    },
                    "required": ["enabled", "start_min", "end_min", "days"],
                    "additionalProperties": false
                }}),
                &["value"],
            ),
            action: Action::Preference { key: "quiet_hours", default: json!(inbox_core::QuietHours::default()), write: true },
        },
        Spec {
            group: "Inbox",
            name: "get_morning_brief",
            description: "Whether the morning brief's line (\"Since last night: …\") shows over the inbox in the morning. Off unless turned on.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Preference { key: "morning_brief", default: json!(false), write: false },
        },
        Spec {
            group: "Inbox",
            name: "set_morning_brief",
            description: "Sets whether the morning brief's line shows over the inbox in the morning.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({"value": {"type": "boolean"}}), &["value"]),
            action: Action::Preference { key: "morning_brief", default: json!(false), write: true },
        },
        Spec {
            group: "Views",
            name: "get_reader",
            description: "How a conversation between people reads: \"turns\" (each person's own words under their face and name, the default) or \"classic\" (every message with its header). Campaigns, newsletters and single messages read the same either way.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Preference { key: "reader", default: json!("turns"), write: false },
        },
        Spec {
            group: "Views",
            name: "set_reader",
            description: "Sets how a conversation between people reads.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({"value": {"type": "string", "enum": ["turns", "classic"], "description": "\"turns\": each person's own words under their face and name; \"classic\": every message with its header."}}), &["value"]),
            action: Action::Preference { key: "reader", default: json!("turns"), write: true },
        },
        Spec {
            group: "Views",
            name: "get_open_motion",
            description: "How a conversation opens and closes: \"instant\" (the conversation takes the list's place in one frame, and the list takes it back the same way; the default) or \"crossfade\" (the list fades out as the conversation fades in; going back, the conversation fades away and the rows slot up into place). Reduce Motion makes it instant whatever is chosen.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Preference { key: "open_motion", default: json!("instant"), write: false },
        },
        Spec {
            group: "Views",
            name: "set_open_motion",
            description: "Sets how a conversation opens and closes (legacy preference; superseded by reduce_motion).",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({"value": {"type": "string", "enum": ["instant", "crossfade"], "description": "\"instant\": a cut, both ways; \"crossfade\": the list and the conversation fade into each other, and going back the rows slot up into place."}}), &["value"]),
            action: Action::Preference { key: "open_motion", default: json!("instant"), write: true },
        },
        Spec {
            group: "Views",
            name: "get_reduce_motion",
            description: "Whether slide, fold, and fade transitions are minimized across the app (Settings › Look › Less movement).",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Preference { key: "reduce_motion", default: json!(false), write: false },
        },
        Spec {
            group: "Views",
            name: "set_reduce_motion",
            description: "Turns app-wide Reduce motion on or off (Settings › Look › Less movement).",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({"value": {"type": "boolean"}}), &["value"]),
            action: Action::Preference { key: "reduce_motion", default: json!(false), write: true },
        },
        Spec {
            group: "Views",
            name: "get_view_layout",
            description: "How the window lays out the list and a conversation: \"zen\" (the list takes the whole window and an open conversation takes its place; the default) or \"split\" (the list keeps a column and the conversation reads beside it). A window narrower than 960 points lays out as zen whatever is chosen.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Preference { key: "view_layout", default: json!("zen"), write: false },
        },
        Spec {
            group: "Views",
            name: "set_view_layout",
            description: "Sets how the window lays out the list and a conversation (Settings › Look › Mail opens).",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({"value": {"type": "string", "enum": ["zen", "split"], "description": "\"zen\": the list full width, a conversation in its place; \"split\": the list in a column, the conversation beside it."}}), &["value"]),
            action: Action::Preference { key: "view_layout", default: json!("zen"), write: true },
        },
        Spec {
            group: "Views",
            name: "get_row_lines",
            description: "How many lines each conversation row takes in mailbox lists (Settings › Look › Lines for each mail): \"auto\" (1 line when wide, 2 lines in narrow panes), \"two-line\" (always 2 lines; the default), or \"one-line\" (always 1 line).",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Preference { key: "row_lines", default: json!("two-line"), write: false },
        },
        Spec {
            group: "Views",
            name: "set_row_lines",
            description: "Sets how many lines each conversation row takes in mailbox lists (Settings › Look › Lines for each mail).",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({"value": {"type": "string", "enum": ["auto", "two-line", "one-line"], "description": "\"auto\": 1 line when wide and 2 lines in narrow panes; \"two-line\": always 2 lines; \"one-line\": always 1 line."}}), &["value"]),
            action: Action::Preference { key: "row_lines", default: json!("two-line"), write: true },
        },
        Spec {
            group: "Views",
            name: "get_split_width",
            description: "The width of Split view's list column, in points (300 to 480; 360 unless changed).",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Preference { key: "split_width", default: json!(360), write: false },
        },
        Spec {
            group: "Views",
            name: "set_split_width",
            description: "Sets the width of Split view's list column, as dragging the divider beside it does.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({"value": {"type": "integer", "minimum": 300, "maximum": 480, "description": "Points."}}), &["value"]),
            action: Action::Preference { key: "split_width", default: json!(360), write: true },
        },
        Spec {
            group: "Views",
            name: "get_contact_pictures",
            description: "Whether people's pictures from the Mac's Contacts show beside their names. Off unless turned on.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Preference { key: "contact_pictures", default: json!(false), write: false },
        },
        Spec {
            group: "Views",
            name: "set_contact_pictures",
            description: "Sets whether people's pictures from the Mac's Contacts show beside their names. Turning it on makes macOS ask the person once for access to Contacts.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({"value": {"type": "boolean"}}), &["value"]),
            action: Action::Preference { key: "contact_pictures", default: json!(false), write: true },
        },
        Spec {
            group: "Views",
            name: "get_gravatar",
            description: "Whether people's pictures are looked up on Gravatar (which tells Gravatar whose mail is read). Off unless turned on.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Preference { key: "gravatar", default: json!(false), write: false },
        },
        Spec {
            group: "Views",
            name: "set_gravatar",
            description: "Sets whether people's pictures are looked up on Gravatar, which tells Gravatar whose mail is read.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({"value": {"type": "boolean"}}), &["value"]),
            action: Action::Preference { key: "gravatar", default: json!(false), write: true },
        },
        Spec {
            group: "Views",
            name: "get_density",
            description: "How tightly the list's rows sit.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Preference { key: "density", default: json!("default"), write: false },
        },
        Spec {
            group: "Views",
            name: "set_density",
            description: "Sets how tightly the list's rows sit.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({"value": {"type": "string", "enum": ["compact", "default", "roomy"]}}), &["value"]),
            action: Action::Preference { key: "density", default: json!("default"), write: true },
        },
        Spec {
            group: "Views",
            name: "get_bundles",
            description: "Whether bundled mail collects into rows in the inbox.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Preference { key: "bundles", default: json!(false), write: false },
        },
        Spec {
            group: "Views",
            name: "set_bundles",
            description: "Sets whether bundled mail collects into rows in the inbox.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({"value": {"type": "boolean"}}), &["value"]),
            action: Action::Preference { key: "bundles", default: json!(false), write: true },
        },
        Spec {
            group: "Views",
            name: "get_splits",
            description: "The person's own splits: saved searches, each a tab with its name and search, in the order made.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Preference { key: "splits", default: json!([]), write: false },
        },
        Spec {
            group: "Views",
            name: "set_splits",
            description: "Replaces the person's own splits, in the order their tabs show.",
            tier: Tier::Manage,
            confirm: true,
            schema: object(json!({"value": splits_schema()}), &["value"]),
            action: Action::Preference { key: "splits", default: json!([]), write: true },
        },
        Spec {
            group: "Views",
            name: "get_tab",
            description: "The built-in inbox tab on screen, or none: \"important\", \"feed\" or \"other\".",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Preference { key: "tab", default: json!(null), write: false },
        },
        Spec {
            group: "Views",
            name: "set_tab",
            description: "Sets the built-in inbox tab on screen.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(
                json!({
                    "value": {
                        "type": ["string", "null"],
                        "enum": ["important", "feed", "other", null],
                        "description": "Null when no built-in tab is on screen."
                    }
                }),
                &["value"],
            ),
            action: Action::Preference { key: "tab", default: json!(null), write: true },
        },
        Spec {
            group: "Views",
            name: "get_nav_hidden",
            description: "Whether the conversation details beside the list are hidden.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Preference { key: "nav_hidden", default: json!(false), write: false },
        },
        Spec {
            group: "Views",
            name: "set_nav_hidden",
            description: "Sets whether the conversation details beside the list are hidden.",
            tier: Tier::Manage,
            confirm: false,
            schema: object(json!({"value": {"type": "boolean"}}), &["value"]),
            action: Action::Preference { key: "nav_hidden", default: json!(false), write: true },
        },
        Spec {
            group: "Addresses you send from",
            name: "get_signatures",
            description: "The signature under each send-as address's words, keyed by the address lowercased.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Preference { key: "signatures", default: json!({}), write: false },
        },
        Spec {
            group: "Addresses you send from",
            name: "set_signatures",
            description: "Replaces every address's signature; an address left out has none.",
            tier: Tier::Manage,
            confirm: true,
            schema: object(json!({"value": signatures_schema()}), &["value"]),
            action: Action::Preference { key: "signatures", default: json!({}), write: true },
        },
        Spec {
            group: "Snippets",
            name: "get_snippets",
            description: "The person's saved replies, in their order; \";\" and a name put one in a message.",
            tier: Tier::Read,
            confirm: false,
            schema: object(json!({}), &[]),
            action: Action::Preference { key: "snippets", default: json!([]), write: false },
        },
        Spec {
            group: "Snippets",
            name: "set_snippets",
            description: "Replaces the person's saved replies.",
            tier: Tier::Manage,
            confirm: true,
            schema: object(json!({"value": snippets_schema()}), &["value"]),
            action: Action::Preference { key: "snippets", default: json!([]), write: true },
        },
    ]
}

/// A theme exactly as its file holds it (docs/themes.md lists the tokens).
fn theme_file_schema() -> Value {
    let colours = |mode: &str| {
        json!({
            "type": "object",
            "maxProperties": Token::ALL.len(),
            "description": format!("Tokens to set in {mode} mode, each a colour: #rrggbb, #rrggbbaa or oklch(L C H)."),
            "additionalProperties": { "type": "string", "minLength": 1, "maxLength": 64 }
        })
    };
    json!({
        "type": "object",
        "properties": {
            "name": { "type": "string", "minLength": 1, "maxLength": NAME_LIMIT, "description": "The name Settings shows." },
            "extends": { "type": "string", "examples": Theme::ALL.map(Theme::id), "description": "The built-in it starts from; \"opencode\" when left out." },
            "accent": { "type": "string", "description": "The accent it comes with, such as \"blue\"; the built-in's when left out." },
            "light": colours("light"),
            "dark": colours("dark")
        },
        "required": ["name"],
        "additionalProperties": false
    })
}

/// The signatures one profile keeps, keyed by the address lowercased.
fn signatures_schema() -> Value {
    json!({
        "type": "object",
        "maxProperties": SIGNATURES,
        "description": "A signature per send-as address, keyed by the address lowercased.",
        "additionalProperties": signature_schema()
    })
}

/// One address's signature: its text, and whether Gmail's own was offered as its start.
fn signature_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "text": { "type": "string", "maxLength": TEXT, "description": "The words under the conventional \"-- \" line." },
            "gmail_offered": { "type": "boolean", "default": false, "description": "Gmail's own signature for the address was offered as its starting text." }
        },
        "required": ["text"],
        "additionalProperties": false
    })
}

/// The saved replies one profile keeps.
fn snippets_schema() -> Value {
    json!({
        "type": "array",
        "maxItems": SNIPPETS,
        "description": "The saved replies, in their order.",
        "items": {
            "type": "object",
            "properties": {
                "name": { "type": "string", "maxLength": SNIPPET_NAME, "description": "The name typed after \";\"." },
                "text": { "type": "string", "maxLength": TEXT, "description": "What the snippet says; {first name} and {name} are the person written to." }
            },
            "required": ["name", "text"],
            "additionalProperties": false
        }
    })
}

/// The person's own splits, each a saved search with the tab's name.
fn splits_schema() -> Value {
    json!({
        "type": "array",
        "maxItems": SPLITS,
        "description": "The person's own splits, in the order their tabs show.",
        "items": {
            "type": "object",
            "properties": {
                "id": { "type": "string", "maxLength": 21, "pattern": "^s[1-9][0-9]{0,17}$", "description": "Its tab's id, such as \"s1\"." },
                "name": { "type": "string", "maxLength": SPLIT_NAME, "description": "The name on its tab." },
                "query": { "type": "string", "minLength": 1, "maxLength": SPLIT_QUERY, "description": "The search it saves." }
            },
            "required": ["id", "name", "query"],
            "additionalProperties": false
        }
    })
}
