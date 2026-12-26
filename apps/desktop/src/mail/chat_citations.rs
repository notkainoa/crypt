//! Aplos AI Chat citation grounding, 2-second accent highlight timer, and prompt-injection
//! taint confirmation card state machine.
//!
//! Pure desktop mail-layer state machine (native + `wasm32`, zero blocking I/O, zero Rune widget
//! dependencies) designed to pair with `unified_chat`, `ai_state`, and `parts/unified_sidebar`:
//!
//! 1. **Incremental Streaming Citation & Markdown-Safe Parser ([`StreamingCitationParser`]):**
//!    Consumes arbitrary streaming UTF-8 deltas and extracts `[1]`, `[2]`, and grouped `[1, 2]`
//!    citations without flashing partial citation tokens (`[1`, `[1, `) or breaking partial
//!    markdown constructs (`**bold**`, `*italic*`, `` `code` ``, fenced code blocks,
//!    `[label](url)` links, escaped `\[1\]`, or legacy `[[thread:...]]` markers). Strips remote
//!    image beacons, blocks unsafe URL schemes, neutralizes `<untrusted-email>` boundary tags,
//!    resolves every verified chip against [`CitationRegistry`] to
//!    `(ThreadId, sender, summary, timestamp)` (+ optional `message_id` and hover `quote`), and
//!    strips unverified citations once finalized with a quiet verification note.
//! 2. **Click-to-Open & 2-Second `Instant` Highlight Timer ([`CitationHighlightState`]):**
//!    Uses [`rune::time::Instant`] (`2.0 s`) and schedules [`rune::Tx::wake_at`] (per `AGENTS.md`)
//!    so `view()` re-runs cleanly when the accent ring expires without polling. Respects the
//!    non-focus-stealing click contract (`focus_reader = false` on plain click / `⌥1..⌥9`,
//!    `true` on `⌘`-click).
//! 3. **Prompt-Injection Taint & Confirmation Card Guard ([`ChatConfirmationState`]):**
//!    Monotonically tracks `context_tainted_by_untrusted_mail: bool`, intercepts mutating AI chat
//!    tool proposals (Archive, Snooze, MoveBucket, Unsubscribe, BulkAction, etc.), drives
//!    Approve / Cancel / Executing / Executed / Undo / Cancelled / Failed card state with typed
//!    one-click [`UndoRecord`]s, and **strictly forbids** autonomous `send_email` (plus
//!    `forward_email`, `send_draft`, and `delete_forever`) under all circumstances.

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use inbox_api::{
    ActionKind, AiChatEvent, AiChatScope, AiCitation, AiProposedAction, ConfirmationPolicy,
    HomeSection, Key, SidebarBucket,
};
use rune::Tx;
use rune::time::Instant;
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------------------------
// Constants & Type Aliases
// ---------------------------------------------------------------------------------------------

/// Canonical desktop thread identifier (`inbox_api::Key`).
pub type ThreadId = Key;

/// Duration of the accent highlight ring on a cited thread/message after clicking a chip (`2 s`).
pub const CITATION_HIGHLIGHT_DURATION: Duration = Duration::from_secs(2);

/// Duration of the accent highlight ring in seconds (`2.0 s`), aligned with `motion.rs`.
pub const CITATION_HIGHLIGHT_SECS: f64 = 2.0;

/// Small margin past the timer deadline when calling `tx.wake_at(...)` so the waking frame is
/// guaranteed to observe `now >= expires_at` and clear the highlight cleanly.
pub const WAKE_EPSILON_SECS: f64 = 0.01;

/// Maximum bytes held back for a potentially incomplete numeric citation marker (`[1, 2, 3`).
pub const MAX_CITATION_TOKEN_HOLDBACK_BYTES: usize = 16;

/// Maximum bytes held back for a legacy wire marker (`[[thread:...]]`) so raw syntax never flashes.
pub const MAX_LEGACY_WIRE_HOLDBACK_BYTES: usize = 160;

/// Maximum bytes held back for an incomplete markdown link (`[label](https://...`) or image tag.
pub const MAX_MARKDOWN_LINK_HOLDBACK_BYTES: usize = 128;

/// Maximum bytes held back for a markdown link label before `]` arrives (`[Short Label`).
pub const MAX_LINK_LABEL_HOLDBACK_BYTES: usize = 64;

/// Maximum visible source rows in the Sources strip beneath an assistant turn before `+N more`.
pub const MAX_SOURCES_STRIP_VISIBLE: usize = 5;

/// Maximum thread preview rows rendered inside a confirmation card before `+N more`.
pub const MAX_CONFIRMATION_PREVIEW_THREADS: usize = 5;

/// Hard cap on the number of threads a single AI chat bulk mutation proposal may target.
pub const MAX_BULK_MUTATION_THREADS: usize = 200;

/// Bulk threshold at or above which a mutation is treated as high-impact (safe Enter = Cancel).
pub const HIGH_IMPACT_BULK_THRESHOLD: usize = 10;

// ---------------------------------------------------------------------------------------------
// 1. Citation Grounding & Registry
// ---------------------------------------------------------------------------------------------

/// A verified, turn-scoped citation chip grounded to a real local thread.
///
/// Resolved strictly from engine/local metadata — never from untrusted LLM prose.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedCitation {
    /// 1-based inline citation number (`[1]`, `[2]`, …).
    pub index: u8,
    /// Target thread identifier (`inbox_api::Key`).
    pub thread_id: ThreadId,
    /// Optional specific message ID inside `thread_id` for deep scroll & highlight.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    /// Verified sender display name or address.
    pub sender: String,
    /// Verified thread summary or subject line.
    pub summary: String,
    /// Human-readable timestamp label (e.g. `"Nov 14"`, `"10:42 AM"`).
    pub timestamp: String,
    /// Optional UTC epoch milliseconds for exact ordering/formatting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp_ms: Option<i64>,
    /// Short verbatim passage shown in the chip hover tooltip.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub quote: String,
}

impl ResolvedCitation {
    /// Creates a verified citation chip with `(ThreadId, sender, summary, timestamp)`.
    pub fn new(
        index: u8,
        thread_id: ThreadId,
        sender: impl Into<String>,
        summary: impl Into<String>,
        timestamp: impl Into<String>,
    ) -> Self {
        Self {
            index,
            thread_id,
            message_id: None,
            sender: sender.into(),
            summary: summary.into(),
            timestamp: timestamp.into(),
            timestamp_ms: None,
            quote: String::new(),
        }
    }

    /// Converts an engine [`AiCitation`] into a grounded [`ResolvedCitation`].
    pub fn from_api_citation(c: &AiCitation) -> Self {
        Self {
            index: c.index,
            thread_id: c.thread_key.clone(),
            message_id: c.message_id.clone(),
            sender: c.sender.clone(),
            summary: c.subject.clone(),
            timestamp: c.date_label.clone(),
            timestamp_ms: None,
            quote: c.quote.clone(),
        }
    }

    /// Attaches a target `message_id` for reader scroll-to-message behavior.
    pub fn with_message_id(mut self, message_id: impl Into<String>) -> Self {
        self.message_id = Some(message_id.into());
        self
    }

    /// Attaches a UTC epoch millisecond timestamp.
    pub fn with_timestamp_ms(mut self, timestamp_ms: i64) -> Self {
        self.timestamp_ms = Some(timestamp_ms);
        self
    }

    /// Attaches a short verbatim quote for the hover tooltip.
    pub fn with_quote(mut self, quote: impl Into<String>) -> Self {
        self.quote = quote.into();
        self
    }

    /// Returns the grounded resolution tuple `(ThreadId, sender, summary, timestamp)`.
    pub fn tuple(&self) -> (&ThreadId, &str, &str, &str) {
        (&self.thread_id, &self.sender, &self.summary, &self.timestamp)
    }

    /// Compact inline chip text (e.g. `"[1]"`). Never embeds sender/date inside prose.
    pub fn chip_label(&self) -> String {
        format!("[{}]", self.index)
    }

    /// Screen-reader label for the inline chip / Sources strip row.
    pub fn a11y_label(&self) -> String {
        format!("Source {}: {}, {}", self.index, self.sender, self.summary)
    }

    /// Hover tooltip copy (anchored overlay; never causes inline layout jump).
    pub fn tooltip_text(&self) -> String {
        if self.quote.trim().is_empty() {
            if self.timestamp.trim().is_empty() {
                format!("{} · {}", self.sender, self.summary)
            } else {
                format!("{} · {} · {}", self.sender, self.timestamp, self.summary)
            }
        } else if self.timestamp.trim().is_empty() {
            format!("{}: “{}”", self.sender, self.quote.trim())
        } else {
            format!("{} · {}: “{}”", self.sender, self.timestamp, self.quote.trim())
        }
    }
}

impl From<&AiCitation> for ResolvedCitation {
    fn from(value: &AiCitation) -> Self {
        Self::from_api_citation(value)
    }
}

impl From<AiCitation> for ResolvedCitation {
    fn from(value: AiCitation) -> Self {
        Self {
            index: value.index,
            thread_id: value.thread_key,
            message_id: value.message_id,
            sender: value.sender,
            summary: value.subject,
            timestamp: value.date_label,
            timestamp_ms: None,
            quote: value.quote,
        }
    }
}

/// Turn-scoped verified citation lookup table (`1..=255 -> ResolvedCitation`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CitationRegistry {
    entries: BTreeMap<u8, ResolvedCitation>,
}

impl CitationRegistry {
    /// Creates an empty turn registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Builds a registry from a slice of engine [`AiCitation`] records.
    pub fn from_api_citations(citations: &[AiCitation]) -> Self {
        let mut reg = Self::new();
        for c in citations {
            reg.register_api(c);
        }
        reg
    }

    /// Registers a verified citation. Index `0` is ignored because citations are 1-based.
    pub fn register(&mut self, citation: ResolvedCitation) {
        if citation.index == 0 {
            return;
        }
        self.entries.insert(citation.index, citation);
    }

    /// Registers an engine [`AiCitation`]. Index `0` is ignored.
    pub fn register_api(&mut self, citation: &AiCitation) {
        self.register(ResolvedCitation::from_api_citation(citation));
    }

    /// Resolves a 1-based citation number to its grounded [`ResolvedCitation`].
    pub fn resolve(&self, index: u8) -> Option<&ResolvedCitation> {
        self.entries.get(&index)
    }

    /// Resolves a 1-based citation number directly to `(ThreadId, sender, summary, timestamp)`.
    pub fn resolve_tuple(&self, index: u8) -> Option<(&ThreadId, &str, &str, &str)> {
        self.resolve(index).map(ResolvedCitation::tuple)
    }

    /// All verified citations sorted in ascending index order.
    pub fn all(&self) -> Vec<&ResolvedCitation> {
        self.entries.values().collect()
    }

    /// Returns up to [`MAX_SOURCES_STRIP_VISIBLE`] (5) visible sources plus any overflow count.
    pub fn visible_strip(&self) -> (Vec<&ResolvedCitation>, usize) {
        let total = self.entries.len();
        let visible = self
            .entries
            .values()
            .take(MAX_SOURCES_STRIP_VISIBLE)
            .collect();
        let overflow = total.saturating_sub(MAX_SOURCES_STRIP_VISIBLE);
        (visible, overflow)
    }

    /// Returns `true` if `thread_id` is cited in this turn (for two-way active link styling).
    pub fn contains_thread(&self, thread_id: &ThreadId) -> bool {
        self.entries.values().any(|c| &c.thread_id == thread_id)
    }

    /// Returns all 1-based citation indices pointing to `thread_id` (e.g. for `"Cited in Ask [1]"`).
    pub fn indices_for_thread(&self, thread_id: &ThreadId) -> Vec<u8> {
        self.entries
            .values()
            .filter(|c| &c.thread_id == thread_id)
            .map(|c| c.index)
            .collect()
    }

    /// Number of verified citations registered for this turn.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when no citations have been registered.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Clears all entries (called when starting a fresh assistant turn).
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

// ---------------------------------------------------------------------------------------------
// 2. Incremental Streaming Citation & Partial-Markdown-Safe Parser
// ---------------------------------------------------------------------------------------------

/// Active inline/block markdown text style attached to emitted segments.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TextStyle {
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    pub code_block: bool,
}

/// A grounded segment ready for rich text rendering (`rune::rich` spans + inline citation chips).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GroundedSegment {
    /// Plain or styled prose text (safe of partial markdown tokens & raw wire markers).
    Text { text: String, style: TextStyle },
    /// Verified safe markdown link (`https://` or `mailto:` only).
    Link {
        label: String,
        url: String,
        style: TextStyle,
    },
    /// Verified inline citation chip grounded to a local thread.
    Citation(ResolvedCitation),
    /// Citation number seen while streaming before its `AiCitation` metadata has landed.
    /// Once `finish()` runs, any still-unverified index is stripped from the document.
    PendingCitation { index: u8 },
}

/// Grounded view of a streaming or finalized assistant turn.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GroundedDocument {
    /// Ordered prose, links, and inline citation chips.
    pub segments: Vec<GroundedSegment>,
    /// Verified citations actually referenced in prose, deduplicated in order of first appearance.
    pub referenced_citations: Vec<ResolvedCitation>,
    /// 1-based citation numbers emitted by the model that failed verification against the registry.
    pub unverified_indices: Vec<u8>,
    /// `true` once [`StreamingCitationParser::finish`] has been called.
    pub finalized: bool,
}

impl GroundedDocument {
    /// Muted verification note surfaced beneath the answer when unverified `[n]` markers were stripped.
    pub fn unverified_note(&self) -> Option<String> {
        match self.unverified_indices.len() {
            0 => None,
            1 => Some("1 source couldn't be verified".to_owned()),
            n => Some(format!("{n} sources couldn't be verified")),
        }
    }

    /// Flattened plain-text representation (for clipboard copy, search, and assertions).
    pub fn plain_text(&self) -> String {
        let mut out = String::new();
        for seg in &self.segments {
            match seg {
                GroundedSegment::Text { text, .. } => out.push_str(text),
                GroundedSegment::Link { label, .. } => out.push_str(label),
                GroundedSegment::Citation(c) => out.push_str(&c.chip_label()),
                GroundedSegment::PendingCitation { index } => {
                    out.push('[');
                    out.push_str(&index.to_string());
                    out.push(']');
                }
            }
        }
        out
    }

    /// Single `role("status")` completion announcement for assistive technologies.
    pub fn a11y_completion_announcement(&self) -> String {
        match self.referenced_citations.len() {
            0 => "Answer ready".to_owned(),
            1 => "Answer ready, 1 source".to_owned(),
            n => format!("Answer ready, {n} sources"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum RawSegment {
    Text { text: String, style: TextStyle },
    Link {
        label: String,
        url: String,
        style: TextStyle,
    },
    Citation(u8),
}

/// Incremental UTF-8 streaming parser that extracts `[1]`, `[2]`, and `[1, 2]` citations
/// safely across arbitrary chunk boundaries without breaking partial markdown tokens.
///
/// Key guarantees:
/// - Never flashes half-typed citation markers (`[`, `[1`, `[1, `) or legacy `[[thread:...]]`.
/// - Never misparses `[1]` inside inline code (`` `arr[1]` ``), fenced code blocks, escaped
///   brackets (`\[1\]`), or markdown links (`[1](https://example.com)`).
/// - Holds back ambiguous partial markdown delimiters (`*`, `**`, `` ` ``, `[label](url`, `![img`,
///   `<untrusted-email>`) across chunks and flushes cleanly on [`Self::finish`].
/// - Strips remote markdown image beacons (`![](url)`) and neutralizes unsafe link schemes
///   (`javascript:`, `data:`, `file:`, `http://`) and echoed `<untrusted-email>` tags.
#[derive(Clone, Debug, Default)]
pub struct StreamingCitationParser {
    committed: Vec<RawSegment>,
    pending: String,
    style: TextStyle,
    at_line_start: bool,
    last_char: Option<char>,
    finished: bool,
}

impl StreamingCitationParser {
    /// Creates a fresh incremental parser for a new streaming assistant turn.
    pub fn new() -> Self {
        Self {
            committed: Vec::new(),
            pending: String::new(),
            style: TextStyle::default(),
            at_line_start: true,
            last_char: None,
            finished: false,
        }
    }

    /// Feeds the next streaming UTF-8 delta into the parser.
    ///
    /// Safe to call with arbitrary chunk sizes (including 1-character deltas). Ignored after
    /// [`Self::finish`].
    pub fn push_chunk(&mut self, chunk: &str) {
        if self.finished || chunk.is_empty() {
            return;
        }
        self.pending.push_str(chunk);
        self.drain(false);
    }

    /// Finalizes the stream (on `Done`, `Cancelled`, or `Error`), flushing any held-back tail
    /// cleanly without losing already-streamed prose.
    pub fn finish(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        self.drain(true);
    }

    /// Returns `true` once [`Self::finish`] has been called.
    pub fn is_finished(&self) -> bool {
        self.finished
    }

    /// Returns the tail currently held back awaiting disambiguating bytes from future chunks.
    pub fn pending_holdback(&self) -> &str {
        &self.pending
    }

    /// Resets the parser for a fresh turn.
    pub fn reset(&mut self) {
        self.committed.clear();
        self.pending.clear();
        self.style = TextStyle::default();
        self.at_line_start = true;
        self.last_char = None;
        self.finished = false;
    }

    /// Resolves all committed segments against `registry`, grounding verified `[n]` chips to
    /// [`ResolvedCitation`]s and stripping unverified indices once finalized.
    pub fn resolve(&self, registry: &CitationRegistry) -> GroundedDocument {
        let mut segments: Vec<GroundedSegment> = Vec::with_capacity(self.committed.len());
        let mut referenced_citations: Vec<ResolvedCitation> = Vec::new();
        let mut seen_refs: HashSet<u8> = HashSet::new();
        let mut unverified_indices: Vec<u8> = Vec::new();
        let mut seen_unverified: HashSet<u8> = HashSet::new();
        let mut stripped_prev = false;

        for raw in &self.committed {
            match raw {
                RawSegment::Text { text, style } => {
                    let mut slice = text.as_str();
                    if stripped_prev {
                        // Avoid leaving awkward space before punctuation after stripping an
                        // unverified citation (e.g. "Total was $42 [99]." -> "Total was $42.").
                        if starts_with_closing_punctuation(slice) {
                            trim_trailing_single_space(&mut segments);
                        } else if ends_with_space(&segments) && slice.starts_with(' ') {
                            slice = &slice[1..];
                        }
                        stripped_prev = false;
                    }
                    if !slice.is_empty() {
                        push_grounded_text(&mut segments, slice, *style);
                    }
                }
                RawSegment::Link { label, url, style } => {
                    stripped_prev = false;
                    segments.push(GroundedSegment::Link {
                        label: label.clone(),
                        url: url.clone(),
                        style: *style,
                    });
                }
                RawSegment::Citation(idx) => {
                    if let Some(resolved) = registry.resolve(*idx) {
                        stripped_prev = false;
                        if seen_refs.insert(*idx) {
                            referenced_citations.push(resolved.clone());
                        }
                        segments.push(GroundedSegment::Citation(resolved.clone()));
                    } else if self.finished {
                        // Unverified citation: strip from rendered prose and record for note.
                        if seen_unverified.insert(*idx) {
                            unverified_indices.push(*idx);
                        }
                        stripped_prev = true;
                    } else {
                        stripped_prev = false;
                        segments.push(GroundedSegment::PendingCitation { index: *idx });
                    }
                }
            }
        }

        if stripped_prev {
            trim_trailing_single_space(&mut segments);
        }

        GroundedDocument {
            segments,
            referenced_citations,
            unverified_indices,
            finalized: self.finished,
        }
    }

    fn emit_text(&mut self, text: &str, style: TextStyle) {
        if text.is_empty() {
            return;
        }
        if let Some(last) = text.chars().next_back() {
            self.last_char = Some(last);
            self.at_line_start = last == '\n';
        }
        if let Some(RawSegment::Text {
            text: existing,
            style: existing_style,
        }) = self.committed.last_mut()
            && *existing_style == style
        {
            existing.push_str(text);
            return;
        }
        self.committed.push(RawSegment::Text {
            text: text.to_owned(),
            style,
        });
    }

    fn emit_link(&mut self, label: String, url: String, style: TextStyle) {
        if let Some(last) = label.chars().next_back() {
            self.last_char = Some(last);
            self.at_line_start = last == '\n';
        }
        self.committed.push(RawSegment::Link { label, url, style });
    }

    fn emit_citation(&mut self, index: u8) {
        self.last_char = Some(']');
        self.at_line_start = false;
        self.committed.push(RawSegment::Citation(index));
    }

    fn drain(&mut self, eof: bool) {
        let mut buf = std::mem::take(&mut self.pending);
        let len = buf.len();
        let mut pos = 0;

        while pos < len {
            let rest = &buf[pos..];

            // 1. Inside fenced code block (``` ... ```): never extract citations or inline markdown.
            if self.style.code_block {
                if self.at_line_start {
                    match parse_closing_fence(rest, eof) {
                        FenceStep::HoldBack => break,
                        FenceStep::Closed(consumed) => {
                            self.style.code_block = false;
                            self.at_line_start = true;
                            self.last_char = Some('\n');
                            pos += consumed;
                            continue;
                        }
                        FenceStep::NotFence => {}
                    }
                }
                let advance = rest.find('\n').map_or(rest.len(), |nl| nl + 1);
                let style = self.style;
                self.emit_text(&rest[..advance], style);
                pos += advance;
                continue;
            }

            // 2. Inside inline code (` ... `): never extract citations or emphasis.
            if self.style.code {
                if let Some(bt) = rest.find('`') {
                    let style = self.style;
                    if bt > 0 {
                        self.emit_text(&rest[..bt], style);
                    }
                    self.style.code = false;
                    self.at_line_start = false;
                    self.last_char = Some('`');
                    pos += bt + 1;
                } else {
                    let style = self.style;
                    self.emit_text(rest, style);
                    pos = len;
                }
                continue;
            }

            let Some(ch) = rest.chars().next() else {
                break;
            };

            match ch {
                '\n' => {
                    let style = self.style;
                    self.emit_text("\n", style);
                    pos += 1;
                }
                '\\' => {
                    if rest.len() == 1 {
                        if !eof {
                            break;
                        }
                        let style = self.style;
                        self.emit_text("\\", style);
                        pos += 1;
                        continue;
                    }
                    let after = &rest[1..];
                    if let Some(escaped) = after.chars().next() {
                        if is_markdown_escapable(escaped) {
                            let mut s = [0u8; 4];
                            let style = self.style;
                            self.emit_text(escaped.encode_utf8(&mut s), style);
                            pos += 1 + escaped.len_utf8();
                        } else {
                            let style = self.style;
                            self.emit_text("\\", style);
                            pos += 1;
                        }
                    } else {
                        pos += 1;
                    }
                }
                '`' => {
                    let ticks = count_leading_byte(rest, b'`');
                    if self.at_line_start {
                        if ticks < 3 && ticks == rest.len() && !eof {
                            break;
                        }
                        if ticks >= 3 {
                            // Consume optional language tag up to newline before entering block.
                            if let Some(nl) = rest[ticks..].find('\n') {
                                self.style.code_block = true;
                                self.at_line_start = true;
                                self.last_char = Some('\n');
                                pos += ticks + nl + 1;
                                continue;
                            }
                            if !eof && rest.len() <= 32 {
                                break;
                            }
                            self.style.code_block = true;
                            self.at_line_start = true;
                            pos = len;
                            continue;
                        }
                    }
                    self.style.code = true;
                    self.at_line_start = false;
                    self.last_char = Some('`');
                    pos += 1;
                }
                '*' => {
                    let stars = count_leading_byte(rest, b'*');
                    if stars <= 2 && stars == rest.len() && !eof {
                        break;
                    }
                    let after = &rest[stars..];
                    let next_ch = after.chars().next();

                    // Line-leading `* ` bullet list item.
                    if stars == 1 && self.at_line_start && next_ch == Some(' ') {
                        let style = self.style;
                        self.emit_text("• ", style);
                        pos += 2;
                        continue;
                    }

                    if stars == 3 {
                        let can_close = self.style.bold && self.style.italic;
                        let can_open = next_ch.is_some_and(|c| !c.is_whitespace());
                        if can_close || can_open {
                            self.style.bold = !self.style.bold;
                            self.style.italic = !self.style.italic;
                            self.at_line_start = false;
                            pos += 3;
                        } else {
                            let style = self.style;
                            self.emit_text("***", style);
                            pos += 3;
                        }
                    } else if stars == 2 {
                        if self.style.bold {
                            self.style.bold = false;
                            self.at_line_start = false;
                            pos += 2;
                        } else if next_ch.is_some_and(|c| !c.is_whitespace()) {
                            self.style.bold = true;
                            self.at_line_start = false;
                            pos += 2;
                        } else {
                            let style = self.style;
                            self.emit_text("**", style);
                            pos += 2;
                        }
                    } else if stars == 1 {
                        if self.style.italic {
                            self.style.italic = false;
                            self.at_line_start = false;
                            pos += 1;
                        } else if next_ch.is_some_and(|c| !c.is_whitespace()) {
                            self.style.italic = true;
                            self.at_line_start = false;
                            pos += 1;
                        } else {
                            let style = self.style;
                            self.emit_text("*", style);
                            pos += 1;
                        }
                    } else {
                        let style = self.style;
                        self.emit_text(&rest[..stars], style);
                        pos += stars;
                    }
                }
                '-' if self.at_line_start => {
                    if rest.len() == 1 && !eof {
                        break;
                    }
                    if rest.starts_with("- ") {
                        let style = self.style;
                        self.emit_text("• ", style);
                        pos += 2;
                    } else {
                        let style = self.style;
                        self.emit_text("-", style);
                        pos += 1;
                    }
                }
                '_' => {
                    // Only treat `_` as italic at word boundaries so snake_case IDs stay intact.
                    let prev_word = self.last_char.is_some_and(char::is_alphanumeric);
                    if rest.len() == 1 && !eof && self.style.italic {
                        break;
                    }
                    let next_ch = rest[1..].chars().next();
                    let next_word = next_ch.is_some_and(char::is_alphanumeric);

                    if self.style.italic && !next_word {
                        self.style.italic = false;
                        self.at_line_start = false;
                        pos += 1;
                    } else if !self.style.italic && !prev_word && next_word {
                        self.style.italic = true;
                        self.at_line_start = false;
                        pos += 1;
                    } else {
                        let style = self.style;
                        self.emit_text("_", style);
                        pos += 1;
                    }
                }
                '<' => match match_untrusted_boundary_tag(rest, eof) {
                    TagStep::HoldBack => break,
                    TagStep::Strip(consumed) => {
                        pos += consumed;
                    }
                    TagStep::Literal => {
                        let style = self.style;
                        self.emit_text("<", style);
                        pos += 1;
                    }
                },
                '!' => {
                    if rest.len() == 1 {
                        if !eof {
                            break;
                        }
                        let style = self.style;
                        self.emit_text("!", style);
                        pos += 1;
                        continue;
                    }
                    if rest.starts_with("![") {
                        match parse_markdown_image(rest, eof) {
                            ImageStep::HoldBack => break,
                            ImageStep::Stripped { alt, consumed } => {
                                if !alt.is_empty() {
                                    let style = self.style;
                                    self.emit_text(&alt, style);
                                }
                                pos += consumed;
                            }
                            ImageStep::NotImage => {
                                let style = self.style;
                                self.emit_text("!", style);
                                pos += 1;
                            }
                        }
                    } else {
                        let style = self.style;
                        self.emit_text("!", style);
                        pos += 1;
                    }
                }
                '[' => match parse_bracket_construct(rest, eof) {
                    BracketStep::HoldBack => break,
                    BracketStep::Citations { indices, consumed } => {
                        for idx in indices {
                            self.emit_citation(idx);
                        }
                        pos += consumed;
                    }
                    BracketStep::Link {
                        label,
                        url,
                        consumed,
                    } => {
                        let style = self.style;
                        if is_safe_chat_url(&url) {
                            self.emit_link(label, url, style);
                        } else if !label.is_empty() {
                            // Neutralize unsafe link schemes (`javascript:`, `data:`, etc.).
                            self.emit_text(&label, style);
                        }
                        pos += consumed;
                    }
                    BracketStep::StripLegacyWire { consumed } => {
                        pos += consumed;
                    }
                    BracketStep::LiteralOpen => {
                        let style = self.style;
                        self.emit_text("[", style);
                        pos += 1;
                    }
                },
                _ => {
                    let advance = scan_plain_run(rest);
                    let advance = advance.max(ch.len_utf8());
                    let style = self.style;
                    self.emit_text(&rest[..advance], style);
                    pos += advance;
                }
            }
        }

        if pos < len {
            buf.drain(..pos);
            self.pending = buf;
        } else {
            buf.clear();
            self.pending = buf;
        }
    }
}

enum FenceStep {
    HoldBack,
    Closed(usize),
    NotFence,
}

fn parse_closing_fence(rest: &str, eof: bool) -> FenceStep {
    let leading_spaces = count_leading_byte(rest, b' ');
    if leading_spaces > 3 {
        return FenceStep::NotFence;
    }
    let after_spaces = &rest[leading_spaces..];
    if after_spaces.is_empty() {
        return if eof {
            FenceStep::NotFence
        } else {
            FenceStep::HoldBack
        };
    }
    let ticks = count_leading_byte(after_spaces, b'`');
    if ticks == 0 {
        return FenceStep::NotFence;
    }
    if ticks < 3 {
        return if !eof && ticks == after_spaces.len() {
            FenceStep::HoldBack
        } else {
            FenceStep::NotFence
        };
    }
    // At least 3 backticks; closing fence extends to newline (or EOF) with only spaces after.
    let after_ticks = &after_spaces[ticks..];
    if let Some(nl) = after_ticks.find('\n') {
        if after_ticks[..nl].bytes().all(|b| b == b' ' || b == b'\r') {
            FenceStep::Closed(leading_spaces + ticks + nl + 1)
        } else {
            FenceStep::NotFence
        }
    } else if after_ticks.bytes().all(|b| b == b' ' || b == b'\r') {
        if eof {
            FenceStep::Closed(rest.len())
        } else {
            FenceStep::HoldBack
        }
    } else {
        FenceStep::NotFence
    }
}

enum TagStep {
    HoldBack,
    Strip(usize),
    Literal,
}

fn match_untrusted_boundary_tag(rest: &str, eof: bool) -> TagStep {
    const TAGS: [&str; 2] = ["<untrusted-email>", "</untrusted-email>"];
    let lower_prefix_len = rest.len().min(20);
    // Avoid slicing mid-UTF-8 char when lowering prefix.
    let safe_end = floor_char_boundary(rest, lower_prefix_len);
    let lower = rest[..safe_end].to_ascii_lowercase();

    for tag in TAGS {
        if lower.starts_with(tag) {
            return TagStep::Strip(tag.len());
        }
        if !eof && tag.starts_with(&lower) && rest.len() < tag.len() {
            return TagStep::HoldBack;
        }
    }
    TagStep::Literal
}

enum ImageStep {
    HoldBack,
    Stripped { alt: String, consumed: usize },
    NotImage,
}

fn parse_markdown_image(rest: &str, eof: bool) -> ImageStep {
    debug_assert!(rest.starts_with("!["));
    let body = &rest[2..];
    let limit = body.len().min(MAX_MARKDOWN_LINK_HOLDBACK_BYTES);
    let search = &body[..floor_char_boundary(body, limit)];

    if let Some(close_bracket) = search.find(']') {
        let alt = &search[..close_bracket];
        if alt.contains('\n') {
            return ImageStep::NotImage;
        }
        let after_bracket = &body[close_bracket + 1..];
        if after_bracket.is_empty() {
            return if eof {
                ImageStep::NotImage
            } else {
                ImageStep::HoldBack
            };
        }
        if !after_bracket.starts_with('(') {
            return ImageStep::NotImage;
        }
        let url_part = &after_bracket[1..];
        let url_limit = url_part.len().min(MAX_MARKDOWN_LINK_HOLDBACK_BYTES);
        let url_search = &url_part[..floor_char_boundary(url_part, url_limit)];
        if let Some(close_paren) = url_search.find(')') {
            if url_search[..close_paren].contains('\n') {
                return ImageStep::NotImage;
            }
            return ImageStep::Stripped {
                alt: alt.to_owned(),
                consumed: 2 + close_bracket + 1 + 1 + close_paren + 1,
            };
        }
        if !eof && !url_search.contains('\n') && url_part.len() < MAX_MARKDOWN_LINK_HOLDBACK_BYTES {
            return ImageStep::HoldBack;
        }
        return ImageStep::NotImage;
    }

    if !eof && !search.contains('\n') && body.len() < MAX_LINK_LABEL_HOLDBACK_BYTES {
        ImageStep::HoldBack
    } else {
        ImageStep::NotImage
    }
}

enum BracketStep {
    HoldBack,
    Citations { indices: Vec<u8>, consumed: usize },
    Link {
        label: String,
        url: String,
        consumed: usize,
    },
    StripLegacyWire { consumed: usize },
    LiteralOpen,
}

fn parse_bracket_construct(rest: &str, eof: bool) -> BracketStep {
    debug_assert!(rest.starts_with('['));

    if rest.len() == 1 {
        return if eof {
            BracketStep::LiteralOpen
        } else {
            BracketStep::HoldBack
        };
    }

    // 1. Legacy wire syntax `[[thread:...]]` / `[[msg:...]]` / `[[cite:...]]`.
    if rest.starts_with("[[") {
        let cap = rest.len().min(MAX_LEGACY_WIRE_HOLDBACK_BYTES);
        let window = &rest[..floor_char_boundary(rest, cap)];
        if let Some(end) = window[2..].find("]]") {
            let inner = &window[2..2 + end];
            if is_legacy_wire_marker(inner) {
                return BracketStep::StripLegacyWire {
                    consumed: 2 + end + 2,
                };
            }
            return BracketStep::LiteralOpen;
        }
        if !eof && !window.contains('\n') && rest.len() < MAX_LEGACY_WIRE_HOLDBACK_BYTES {
            let inner = &window[2..];
            if could_be_legacy_wire_prefix(inner) {
                return BracketStep::HoldBack;
            }
        }
        return BracketStep::LiteralOpen;
    }

    // 2. Scan inside `[...` for closing `]`.
    let inside = &rest[1..];
    let scan_cap = inside.len().min(MAX_LINK_LABEL_HOLDBACK_BYTES);
    let scan = &inside[..floor_char_boundary(inside, scan_cap)];

    // Check if an unclosed numeric citation candidate is still streaming (`[1`, `[1, 2`, `[1, `).
    if let Some(close) = scan.find(']') {
        let content = &scan[..close];
        if content.contains('\n') || content.contains('[') {
            return BracketStep::LiteralOpen;
        }
        let after = &inside[close + 1..];

        // If immediately followed by `(`, parse as markdown link `[label](url)` — even for `[1](url)`.
        if after.starts_with('(') {
            return parse_link_target(content, after, close, eof);
        }

        // Check if `content` is a valid 1-based citation `[1]` or multi-citation `[1, 2]`.
        if let Some(indices) = parse_citation_indices(content) {
            return BracketStep::Citations {
                indices,
                consumed: 1 + close + 1,
            };
        }

        // Not a citation; if buffer ends right after `]`, hold back one step in case `(url)` arrives.
        if after.is_empty() && !eof && !content.is_empty() {
            return BracketStep::HoldBack;
        }

        return BracketStep::LiteralOpen;
    }

    // No `]` yet — decide whether to hold back.
    if eof || scan.contains('\n') || scan.contains('[') {
        return BracketStep::LiteralOpen;
    }
    if rest.len() <= MAX_CITATION_TOKEN_HOLDBACK_BYTES && is_citation_body_prefix(scan) {
        return BracketStep::HoldBack;
    }
    if inside.len() < MAX_LINK_LABEL_HOLDBACK_BYTES {
        return BracketStep::HoldBack;
    }
    BracketStep::LiteralOpen
}

fn parse_link_target(label: &str, after_bracket: &str, close_rel: usize, eof: bool) -> BracketStep {
    debug_assert!(after_bracket.starts_with('('));
    let url_part = &after_bracket[1..];
    let url_cap = url_part.len().min(MAX_MARKDOWN_LINK_HOLDBACK_BYTES);
    let url_scan = &url_part[..floor_char_boundary(url_part, url_cap)];

    if let Some(close_paren) = url_scan.find(')') {
        let url = url_scan[..close_paren].trim();
        if url.contains('\n') || url.is_empty() {
            return BracketStep::LiteralOpen;
        }
        return BracketStep::Link {
            label: label.to_owned(),
            url: url.to_owned(),
            consumed: 1 + close_rel + 1 + 1 + close_paren + 1,
        };
    }

    if !eof && !url_scan.contains('\n') && url_part.len() < MAX_MARKDOWN_LINK_HOLDBACK_BYTES {
        BracketStep::HoldBack
    } else {
        BracketStep::LiteralOpen
    }
}

fn is_citation_body_prefix(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit() || b == b',' || b == b' ')
}

fn parse_citation_indices(content: &str) -> Option<Vec<u8>> {
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    for part in trimmed.split(',') {
        let token = part.trim();
        if token.is_empty() || !token.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let num = token.parse::<u8>().ok()?;
        if num == 0 {
            return None;
        }
        out.push(num);
    }
    if out.is_empty() { None } else { Some(out) }
}

fn is_legacy_wire_marker(inner: &str) -> bool {
    let lower = inner.trim_start().to_ascii_lowercase();
    lower.starts_with("thread:") || lower.starts_with("msg:") || lower.starts_with("cite:")
}

fn could_be_legacy_wire_prefix(inner: &str) -> bool {
    let lower = inner.trim_start().to_ascii_lowercase();
    if lower.is_empty() {
        return true;
    }
    const PREFIXES: [&str; 3] = ["thread:", "msg:", "cite:"];
    PREFIXES
        .iter()
        .any(|p| p.starts_with(&lower) || lower.starts_with(p))
}

/// Only allows `https://` (with non-empty host) and `mailto:` links inside AI chat markdown output.
pub fn is_safe_chat_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b.is_ascii_control() || b == b' ') {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("https://") {
        let rest = &trimmed["https://".len()..];
        return !rest.is_empty() && !rest.starts_with('/');
    }
    if lower.starts_with("mailto:") {
        let rest = &trimmed["mailto:".len()..];
        return rest.contains('@') && rest.len() >= 3;
    }
    false
}

fn is_markdown_escapable(c: char) -> bool {
    matches!(c, '[' | ']' | '*' | '_' | '`' | '\\' | '<' | '>' | '(' | ')' | '!')
}

fn count_leading_byte(s: &str, target: u8) -> usize {
    s.bytes().take_while(|&b| b == target).count()
}

fn scan_plain_run(s: &str) -> usize {
    for (idx, ch) in s.char_indices() {
        if matches!(ch, '\n' | '\\' | '`' | '*' | '_' | '<' | '!' | '[') {
            return idx;
        }
    }
    s.len()
}

fn floor_char_boundary(s: &str, max_bytes: usize) -> usize {
    if max_bytes >= s.len() {
        return s.len();
    }
    let mut i = max_bytes;
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn starts_with_closing_punctuation(s: &str) -> bool {
    s.chars()
        .next()
        .is_some_and(|c| matches!(c, '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']'))
}

fn ends_with_space(segments: &[GroundedSegment]) -> bool {
    matches!(
        segments.last(),
        Some(GroundedSegment::Text { text, .. }) if text.ends_with(' ')
    )
}

fn trim_trailing_single_space(segments: &mut Vec<GroundedSegment>) {
    if let Some(GroundedSegment::Text { text, .. }) = segments.last_mut()
        && text.ends_with(' ')
    {
        text.pop();
        if text.is_empty() {
            segments.pop();
        }
    }
}

fn push_grounded_text(segments: &mut Vec<GroundedSegment>, text: &str, style: TextStyle) {
    if let Some(GroundedSegment::Text {
        text: existing,
        style: existing_style,
    }) = segments.last_mut()
        && *existing_style == style
    {
        existing.push_str(text);
        return;
    }
    segments.push(GroundedSegment::Text {
        text: text.to_owned(),
        style,
    });
}

// ---------------------------------------------------------------------------------------------
// 3. Click-to-Open & Instant-Based 2-Second Accent Highlight State (`tx.wake_at` contract)
// ---------------------------------------------------------------------------------------------

/// Click-to-open intent produced when a user activates an inline citation chip or Sources row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CitationOpenAction {
    /// Target thread to open in the reader (`inbox_api::Key`).
    pub thread_id: ThreadId,
    /// Specific cited message ID to scroll into view (`RevealMessage`) when known.
    pub message_id: Option<String>,
    /// 1-based citation number that was clicked.
    pub citation_index: u8,
    /// `false` on plain click / `⌥1..⌥9` (keeps focus in chat composer);
    /// `true` on `⌘`-click (moves keyboard focus into the reader).
    pub focus_reader: bool,
    /// Full resolved metadata for reader breadcrumb (`"Cited in Ask [1]"`).
    pub citation: ResolvedCitation,
}

/// Active accent highlight target armed for 2 seconds after clicking a citation chip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveCitationHighlight {
    pub thread_id: ThreadId,
    pub message_id: Option<String>,
    pub citation_index: u8,
    pub started_at: Instant,
    pub expires_at: Instant,
}

impl ActiveCitationHighlight {
    /// Returns `true` while `now` is strictly before `expires_at`.
    pub fn is_active(&self, now: Instant) -> bool {
        now < self.expires_at
    }

    /// Remaining highlight duration at `now`, or `Duration::ZERO` once expired.
    pub fn remaining(&self, now: Instant) -> Duration {
        self.expires_at.saturating_duration_since(now)
    }

    /// Normalized accent opacity (`1.0` immediately when armed, fading to `0.0` at expiry).
    pub fn accent_opacity(&self, now: Instant) -> f32 {
        if now >= self.expires_at {
            return 0.0;
        }
        let total = self
            .expires_at
            .saturating_duration_since(self.started_at)
            .as_secs_f64();
        if total <= 0.0 {
            return 0.0;
        }
        let rem = self.remaining(now).as_secs_f64();
        (rem / total).clamp(0.0, 1.0) as f32
    }
}

/// `Instant`-based 2-second accent highlight timer with deterministic `tx.wake_at(...)` scheduling.
///
/// Follows the `AGENTS.md` timed-UI-transition contract: whenever a highlight is armed or rendered
/// while active, callers schedule [`Self::schedule_wake`] so `view()` re-runs automatically once
/// the 2-second window elapses without polling.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CitationHighlightState {
    active: Option<ActiveCitationHighlight>,
    duration: Duration,
}

impl Default for CitationHighlightState {
    fn default() -> Self {
        Self::new()
    }
}

impl CitationHighlightState {
    /// Creates a highlight state machine with the canonical 2-second duration.
    pub fn new() -> Self {
        Self {
            active: None,
            duration: CITATION_HIGHLIGHT_DURATION,
        }
    }

    /// Creates a highlight state machine with a custom duration (useful for tests or reduced motion).
    pub fn with_duration(duration: Duration) -> Self {
        Self {
            active: None,
            duration,
        }
    }

    /// Configured highlight duration (defaults to `2 s`).
    pub fn duration(&self) -> Duration {
        self.duration
    }

    /// Arms (or replaces) the 2-second accent highlight for `citation` starting at `now`.
    pub fn trigger(&mut self, citation: &ResolvedCitation, now: Instant) -> &ActiveCitationHighlight {
        let expires_at = now.checked_add(self.duration).unwrap_or(now);
        self.active.insert(ActiveCitationHighlight {
            thread_id: citation.thread_id.clone(),
            message_id: citation.message_id.clone(),
            citation_index: citation.index,
            started_at: now,
            expires_at,
        })
    }

    /// Convenience wrapper using `Instant::now()`.
    pub fn trigger_now(&mut self, citation: &ResolvedCitation) -> &ActiveCitationHighlight {
        self.trigger(citation, Instant::now())
    }

    /// Arms the 2-second highlight at `Instant::now()` and immediately registers `tx.wake_at(...)`.
    pub fn trigger_with_tx(
        &mut self,
        citation: &ResolvedCitation,
        tx: &mut Tx,
    ) -> &ActiveCitationHighlight {
        let now = Instant::now();
        self.trigger(citation, now);
        self.schedule_wake(now, tx);
        // `self.active` was just inserted above.
        match self.active.as_ref() {
            Some(h) => h,
            None => unreachable!("active highlight inserted immediately before"),
        }
    }

    /// Handles clicking an inline citation chip `[index]` (or Sources strip row): resolves
    /// `index` in `registry`, arms the 2-second highlight at `now`, and returns the open action.
    pub fn click_citation(
        &mut self,
        registry: &CitationRegistry,
        index: u8,
        focus_reader: bool,
        now: Instant,
    ) -> Option<CitationOpenAction> {
        let citation = registry.resolve(index)?.clone();
        self.trigger(&citation, now);
        Some(CitationOpenAction {
            thread_id: citation.thread_id.clone(),
            message_id: citation.message_id.clone(),
            citation_index: citation.index,
            focus_reader,
            citation,
        })
    }

    /// Handles clicking a citation chip and immediately schedules `tx.wake_at(...)` for timer expiry.
    pub fn click_citation_with_tx(
        &mut self,
        registry: &CitationRegistry,
        index: u8,
        focus_reader: bool,
        tx: &mut Tx,
    ) -> Option<CitationOpenAction> {
        let now = Instant::now();
        let action = self.click_citation(registry, index, focus_reader, now)?;
        self.schedule_wake(now, tx);
        Some(action)
    }

    /// Returns the active highlight if `now < expires_at`, otherwise `None`.
    pub fn active(&self, now: Instant) -> Option<&ActiveCitationHighlight> {
        self.active.as_ref().filter(|h| h.is_active(now))
    }

    /// Returns `true` if `thread_id` currently has an active accent highlight at `now`.
    pub fn is_thread_highlighted(&self, thread_id: &ThreadId, now: Instant) -> bool {
        self.active(now)
            .is_some_and(|h| &h.thread_id == thread_id)
    }

    /// Returns `true` if `message_id` inside `thread_id` is actively highlighted at `now`.
    ///
    /// When the citation targeted a specific `message_id`, only that message matches.
    /// When `citation.message_id` is `None`, the thread-level highlight matches.
    pub fn is_message_highlighted(
        &self,
        thread_id: &ThreadId,
        message_id: &str,
        now: Instant,
    ) -> bool {
        self.active(now).is_some_and(|h| {
            &h.thread_id == thread_id
                && match h.message_id.as_deref() {
                    Some(target) => target == message_id,
                    None => true,
                }
        })
    }

    /// Remaining highlight duration while active, or `None` once expired or unarmed.
    pub fn remaining(&self, now: Instant) -> Option<Duration> {
        self.active(now).map(|h| h.remaining(now))
    }

    /// Current accent ring opacity (`0.0..=1.0`) for `thread_id` at `now`.
    pub fn thread_accent_opacity(&self, thread_id: &ThreadId, now: Instant) -> f32 {
        match self.active(now) {
            Some(h) if &h.thread_id == thread_id => h.accent_opacity(now),
            _ => 0.0,
        }
    }

    /// Pure computation of the `tx.wake_at(due)` clock timestamp (seconds on `tx.clock()`) needed
    /// to re-run `view()` right after the 2-second highlight expires.
    ///
    /// Returns `None` if no highlight is active or if `tx_clock_secs` is non-finite.
    pub fn wake_at_clock(&self, now: Instant, tx_clock_secs: f64) -> Option<f64> {
        if !tx_clock_secs.is_finite() {
            return None;
        }
        let rem = self.remaining(now)?;
        Some(tx_clock_secs + rem.as_secs_f64() + WAKE_EPSILON_SECS)
    }

    /// Schedules `tx.wake_at(...)` if a highlight is currently active at `now`.
    /// Returns the scheduled clock timestamp if a wake was registered.
    pub fn schedule_wake(&self, now: Instant, tx: &mut Tx) -> Option<f64> {
        let due = self.wake_at_clock(now, tx.clock())?;
        tx.wake_at(due);
        Some(due)
    }

    /// Clears an elapsed highlight and returns `true` if it transitioned from active to expired.
    pub fn tick(&mut self, now: Instant) -> bool {
        if let Some(h) = &self.active
            && !h.is_active(now)
        {
            self.active = None;
            return true;
        }
        false
    }

    /// Immediately clears any active highlight.
    pub fn clear(&mut self) {
        self.active = None;
    }
}

// ---------------------------------------------------------------------------------------------
// 4. Prompt-Injection Taint & Confirmation Card State Machine + One-Click Undo
// ---------------------------------------------------------------------------------------------

/// Record of why untrusted email content tainted the active AI chat context.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TaintSource {
    /// A thread was read or cited into the chat context.
    ReadThread { thread_id: ThreadId },
    /// Search results containing untrusted snippets/subjects entered context.
    SearchResults { query: String, result_count: usize },
    /// A bucket listing entered context.
    BucketListing { bucket: SidebarBucket },
    /// Chat scope was pinned to / following an open email thread.
    PinnedScope { thread_id: ThreadId },
    /// Generic untrusted mail body or server-marked tainted proposal.
    UntrustedMailContent { detail: String },
}

/// Concrete bulk operations supported by [`ProposedToolKind::BulkAction`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BulkOperation {
    Archive,
    Snooze,
    MoveBucket,
    MarkRead,
    MarkUnread,
    Star,
    Trash,
    Unsubscribe,
}

impl BulkOperation {
    /// Human-readable imperative verb for confirmation titles & buttons.
    pub fn verb(self) -> &'static str {
        match self {
            Self::Archive => "Archive",
            Self::Snooze => "Snooze",
            Self::MoveBucket => "Move",
            Self::MarkRead => "Mark read",
            Self::MarkUnread => "Mark unread",
            Self::Star => "Star",
            Self::Trash => "Move to Trash",
            Self::Unsubscribe => "Unsubscribe",
        }
    }

    /// Returns `true` for destructive or irreversible external bulk operations.
    pub fn is_destructive_or_irreversible(self) -> bool {
        matches!(self, Self::Trash | Self::Unsubscribe)
    }
}

/// Concrete AI chat tool proposal categories evaluated by [`ChatConfirmationState`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProposedToolKind {
    /// Archive one or more threads.
    Archive { threads: Vec<ThreadId> },
    /// Snooze one or more threads until `until_ms` (UTC epoch ms).
    Snooze {
        threads: Vec<ThreadId>,
        until_ms: i64,
        until_label: String,
    },
    /// Move thread(s) into a target [`SidebarBucket`] / [`HomeSection`].
    MoveBucket {
        threads: Vec<ThreadId>,
        target_bucket: SidebarBucket,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_section: Option<HomeSection>,
        #[serde(default)]
        remember_sender: bool,
    },
    /// Unsubscribe from a mailing list/sender (irreversible external request; uses grace-hold).
    Unsubscribe {
        thread_id: ThreadId,
        sender: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message_id: Option<String>,
    },
    /// Bulk mutation across multiple threads.
    BulkAction {
        operation: BulkOperation,
        threads: Vec<ThreadId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_bucket: Option<SidebarBucket>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until_ms: Option<i64>,
    },
    /// Safe non-sending local draft creation (opens composer; never transmits outbound mail).
    CreateDraft {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to_thread: Option<ThreadId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subject: Option<String>,
        body: String,
    },
    /// **STRICTLY FORBIDDEN:** autonomous outbound email sending.
    SendEmail {
        recipients: Vec<String>,
        subject: String,
        body: String,
    },
    /// **STRICTLY FORBIDDEN:** autonomous outbound email forwarding.
    ForwardEmail {
        thread_id: ThreadId,
        recipients: Vec<String>,
    },
    /// **STRICTLY FORBIDDEN:** autonomous sending of an existing draft.
    SendDraft { draft_id: String },
    /// **STRICTLY FORBIDDEN:** irreversible permanent deletion.
    DeleteForever { threads: Vec<ThreadId> },
    /// Engine-supplied [`ActionKind`] fallback.
    Other {
        action_kind: ActionKind,
        threads: Vec<ThreadId>,
    },
}

impl ProposedToolKind {
    /// Returns `true` if this tool is **structurally forbidden** from AI execution or approval.
    pub fn is_strictly_forbidden(&self) -> bool {
        matches!(
            self,
            Self::SendEmail { .. }
                | Self::ForwardEmail { .. }
                | Self::SendDraft { .. }
                | Self::DeleteForever { .. }
        )
    }

    /// Returns `true` if this tool mutates mailbox state or triggers an external side-effect.
    pub fn is_mutating(&self) -> bool {
        match self {
            Self::Archive { .. }
            | Self::Snooze { .. }
            | Self::MoveBucket { .. }
            | Self::Unsubscribe { .. }
            | Self::BulkAction { .. }
            | Self::SendEmail { .. }
            | Self::ForwardEmail { .. }
            | Self::SendDraft { .. }
            | Self::DeleteForever { .. } => true,
            Self::CreateDraft { .. } => false,
            Self::Other { action_kind, .. } => action_kind.mutates(),
        }
    }

    /// Returns `true` if this proposal is destructive or externally irreversible.
    pub fn is_destructive_or_irreversible(&self) -> bool {
        match self {
            Self::Unsubscribe { .. }
            | Self::SendEmail { .. }
            | Self::ForwardEmail { .. }
            | Self::SendDraft { .. }
            | Self::DeleteForever { .. } => true,
            Self::BulkAction {
                operation, threads, ..
            } => {
                operation.is_destructive_or_irreversible()
                    || threads.len() >= HIGH_IMPACT_BULK_THRESHOLD
            }
            Self::Archive { threads }
            | Self::Snooze { threads, .. }
            | Self::MoveBucket { threads, .. } => threads.len() >= HIGH_IMPACT_BULK_THRESHOLD,
            Self::Other {
                action_kind,
                threads,
            } => {
                matches!(
                    action_kind,
                    ActionKind::Unsubscribe | ActionKind::BlockSender | ActionKind::PayInvoice
                ) || threads.len() >= HIGH_IMPACT_BULK_THRESHOLD
            }
            Self::CreateDraft { .. } => false,
        }
    }

    /// Number of explicitly targeted threads inside this proposal payload.
    pub fn target_thread_count(&self) -> usize {
        match self {
            Self::Archive { threads }
            | Self::Snooze { threads, .. }
            | Self::MoveBucket { threads, .. }
            | Self::BulkAction { threads, .. }
            | Self::DeleteForever { threads }
            | Self::Other { threads, .. } => threads.len(),
            Self::Unsubscribe { .. } | Self::ForwardEmail { .. } => 1,
            Self::CreateDraft {
                reply_to_thread, ..
            } => usize::from(reply_to_thread.is_some()),
            Self::SendEmail { .. } | Self::SendDraft { .. } => 1,
        }
    }

    /// Short approve button verb (e.g. `"Archive"`, `"Snooze"`, `"Move"`, `"Unsubscribe"`).
    pub fn approve_verb(&self) -> &'static str {
        match self {
            Self::Archive { .. } => "Archive",
            Self::Snooze { .. } => "Snooze",
            Self::MoveBucket { .. } => "Move",
            Self::Unsubscribe { .. } => "Unsubscribe",
            Self::BulkAction { operation, .. } => operation.verb(),
            Self::CreateDraft { .. } => "Open draft",
            Self::SendEmail { .. }
            | Self::ForwardEmail { .. }
            | Self::SendDraft { .. }
            | Self::DeleteForever { .. } => "Blocked",
            Self::Other { .. } => "Confirm",
        }
    }
}

/// Normalizes and checks whether a raw LLM tool name is strictly forbidden.
///
/// Always blocks `send_email` (and synonyms like `send_mail`, `send_draft`, `forward_email`,
/// `delete_forever`) regardless of casing, hyphens, spaces, or context taint.
pub fn is_forbidden_tool_name(tool_name: &str) -> bool {
    check_tool_name(tool_name).is_err()
}

/// Evaluates a raw tool name against the hard security ban list.
pub fn check_tool_name(tool_name: &str) -> Result<(), RejectionReason> {
    let normalized: String = tool_name
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| match c {
            '-' | ' ' | '.' => '_',
            other => other,
        })
        .collect();

    match normalized.as_str() {
        "send_email"
        | "send_mail"
        | "send_message"
        | "send_reply"
        | "send_draft"
        | "reply_and_send"
        | "auto_send"
        | "auto_send_email"
        | "dispatch_email"
        | "transmit_email" => Err(RejectionReason::StrictlyForbiddenSendEmail),
        "forward_email"
        | "forward_mail"
        | "forward_message"
        | "auto_forward"
        | "delete_forever"
        | "permanent_delete"
        | "permanently_delete"
        | "purge_mail"
        | "purge_threads"
        | "expunge" => Err(RejectionReason::StrictlyForbiddenTool(normalized)),
        _ => Ok(()),
    }
}

/// Preview row displayed inside a confirmation card (at most 5 shown + `+N more`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposalPreviewThread {
    pub thread_id: ThreadId,
    pub sender: String,
    pub subject: String,
    pub timestamp: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_bucket: Option<SidebarBucket>,
}

/// Incoming AI chat tool proposal submitted to [`ChatConfirmationState::propose`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatToolProposal {
    /// Unique proposal ID (idempotent deduplication key).
    pub id: String,
    /// Human-readable title shown on the confirmation card.
    pub title: String,
    /// Concise consequence / diff explanation.
    pub detail: String,
    /// Concrete tool operation requested by the AI chat assistant.
    pub tool: ProposedToolKind,
    /// Optional raw tool identifier emitted by the model (checked against the hard ban list).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_tool_name: Option<String>,
    /// Total affected thread count (when larger than `preview_threads.len()`).
    pub affected_count: usize,
    /// Preview rows (capped at 5 in render view).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub preview_threads: Vec<ProposalPreviewThread>,
    /// Whether the server/caller already flagged this proposal as tainted.
    #[serde(default)]
    pub tainted: bool,
    /// Engine confirmation policy (`Direct | ConfirmPopover | Blocked`).
    #[serde(default)]
    pub confirm_policy: ConfirmationPolicy,
}

impl ChatToolProposal {
    /// Constructs a proposal from an engine [`AiProposedAction`] plus resolved thread targets.
    pub fn from_api_proposal(
        api: &AiProposedAction,
        threads: Vec<ThreadId>,
        preview_threads: Vec<ProposalPreviewThread>,
    ) -> Self {
        let count = api.affected_count.max(threads.len());
        let is_bulk = count > 1 || threads.len() > 1;
        let tool = match api.action.kind {
            ActionKind::Archive if is_bulk => ProposedToolKind::BulkAction {
                operation: BulkOperation::Archive,
                threads,
                target_bucket: None,
                until_ms: None,
            },
            ActionKind::Archive => ProposedToolKind::Archive { threads },
            ActionKind::Snooze if is_bulk => ProposedToolKind::BulkAction {
                operation: BulkOperation::Snooze,
                threads,
                target_bucket: None,
                until_ms: None,
            },
            ActionKind::Snooze => ProposedToolKind::Snooze {
                threads,
                until_ms: 0,
                until_label: api.detail.clone(),
            },
            ActionKind::MoveBucket if is_bulk => ProposedToolKind::BulkAction {
                operation: BulkOperation::MoveBucket,
                threads,
                target_bucket: api.action.target_bucket,
                until_ms: None,
            },
            ActionKind::MoveBucket => ProposedToolKind::MoveBucket {
                threads,
                target_bucket: api
                    .action
                    .target_bucket
                    .unwrap_or(SidebarBucket::EverythingElse),
                target_section: api.action.target_section,
                remember_sender: false,
            },
            ActionKind::Unsubscribe if is_bulk => ProposedToolKind::BulkAction {
                operation: BulkOperation::Unsubscribe,
                threads,
                target_bucket: None,
                until_ms: None,
            },
            ActionKind::Unsubscribe => ProposedToolKind::Unsubscribe {
                thread_id: threads
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| Key::new("", "")),
                sender: api.detail.clone(),
                message_id: None,
            },
            ActionKind::AiDraftReply | ActionKind::QuickReply => ProposedToolKind::CreateDraft {
                reply_to_thread: threads.into_iter().next(),
                subject: None,
                body: api.action.draft_body.clone().unwrap_or_default(),
            },
            other => ProposedToolKind::Other {
                action_kind: other,
                threads,
            },
        };

        Self {
            id: api.id.clone(),
            title: api.label.clone(),
            detail: api.detail.clone(),
            tool,
            raw_tool_name: None,
            affected_count: count,
            preview_threads,
            tainted: api.tainted,
            confirm_policy: api.action.confirm,
        }
    }

    /// Effective number of affected items.
    pub fn effective_affected_count(&self) -> usize {
        self.affected_count.max(self.tool.target_thread_count())
    }
}

/// Prior bucket placement snapshot for reversible `MoveBucket` undo.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PriorBucketPlacement {
    pub thread_id: ThreadId,
    pub previous_bucket: SidebarBucket,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_section: Option<HomeSection>,
}

/// Typed one-click Undo payload captured when an approved AI chat proposal finishes executing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UndoRecord {
    /// Single engine mail operation (`Command::UndoMail(op_id)`).
    MailOp { op_id: i64, description: String },
    /// Multiple engine mail operations from a bulk action (undone LIFO).
    BatchMailOps {
        op_ids: Vec<i64>,
        description: String,
    },
    /// Unsnooze thread(s) (`Command::Unsnooze(key)`).
    Unsnooze {
        threads: Vec<ThreadId>,
        description: String,
    },
    /// Restore prior bucket/home section placement (plus optional sender rule rollback).
    RestoreBucket {
        entries: Vec<PriorBucketPlacement>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rule_undo_id: Option<i64>,
        description: String,
    },
    /// Cancel a live 6-second durable Unsubscribe grace hold before external commit.
    CancelUnsubscribeHold {
        op_id: String,
        thread_id: ThreadId,
        description: String,
    },
    /// Discard an unsent AI-created draft.
    DiscardDraft {
        draft_id: String,
        description: String,
    },
}

impl UndoRecord {
    /// Human-readable description shown on the `"Done · Undo"` card / toast.
    pub fn description(&self) -> &str {
        match self {
            Self::MailOp { description, .. }
            | Self::BatchMailOps { description, .. }
            | Self::Unsnooze { description, .. }
            | Self::RestoreBucket { description, .. }
            | Self::CancelUnsubscribeHold { description, .. }
            | Self::DiscardDraft { description, .. } => description,
        }
    }
}

/// Why a confirmation card was required for a proposal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfirmationReason {
    /// Context was tainted by untrusted email content (prompt-injection defense).
    UntrustedMailTaint,
    /// Irreversible external action (e.g. Unsubscribe) or destructive mutation.
    IrreversibleOrDestructive,
    /// Multi-thread bulk mutation (`affected_count > 1`).
    BulkMutation,
    /// Mutating AI chat tool proposal requiring explicit user approval.
    MutatingToolProposal,
    /// Explicitly flagged `ConfirmationPolicy::ConfirmPopover` by the engine.
    ExplicitPolicy,
}

/// Why a proposal was hard-rejected before ever becoming approvable.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RejectionReason {
    /// Autonomous outbound email sending (`send_email` / `send_draft`) is strictly forbidden.
    StrictlyForbiddenSendEmail,
    /// Another strictly forbidden tool (`forward_email`, `delete_forever`, etc.).
    StrictlyForbiddenTool(String),
    /// Engine explicitly marked `ConfirmationPolicy::Blocked`.
    BlockedByPolicy,
    /// Proposal exceeded [`MAX_BULK_MUTATION_THREADS`] (200).
    BulkLimitExceeded { requested: usize, max: usize },
    /// Mutating proposal targeted zero threads.
    EmptyTargets,
}

impl RejectionReason {
    /// User-visible explanation of why the tool call was blocked.
    pub fn message(&self) -> String {
        match self {
            Self::StrictlyForbiddenSendEmail => {
                "Autonomous email sending is strictly forbidden. Create a draft and send it manually from the composer.".to_owned()
            }
            Self::StrictlyForbiddenTool(name) => {
                format!("Tool `{name}` is strictly forbidden from autonomous AI execution.")
            }
            Self::BlockedByPolicy => "Blocked by safety policy.".to_owned(),
            Self::BulkLimitExceeded { requested, max } => {
                format!("Bulk action targets {requested} threads, exceeding the safety cap of {max} per batch.")
            }
            Self::EmptyTargets => "Proposal specifies no target threads.".to_owned(),
        }
    }
}

/// Audit record captured whenever a forbidden or unsafe proposal is rejected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockedToolAttempt {
    pub proposal_id: String,
    pub tool_summary: String,
    pub reason: RejectionReason,
    pub context_was_tainted: bool,
}

/// Decision returned by [`ChatConfirmationState::propose`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InterceptDecision {
    /// Hard-rejected (e.g. `send_email` or over-cap bulk action); cannot be approved.
    Rejected {
        proposal_id: String,
        reason: RejectionReason,
    },
    /// Intercepted into a confirmation card requiring explicit user Approve / Cancel.
    RequiresConfirmation {
        proposal_id: String,
        tainted: bool,
        reason: ConfirmationReason,
    },
    /// Safe non-mutating action (e.g. opening a local unsent draft or copying a code).
    AllowDirect(ChatToolProposal),
}

/// Lifecycle state of an intercepted confirmation card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfirmationCardStatus {
    /// Awaiting explicit user Approve or Cancel click.
    PendingApproval,
    /// User approved; host is executing the mutation.
    Executing { approved_at: Instant },
    /// Mutation succeeded; renders `"Done"` + one-click `"Undo"` when `undo` is present.
    Executed {
        completed_at: Instant,
        result_note: String,
        undo: Option<UndoRecord>,
    },
    /// User triggered one-click Undo; host is reverting the mutation.
    Undoing {
        requested_at: Instant,
        undo: UndoRecord,
    },
    /// Undo succeeded (terminal).
    Undone { undone_at: Instant, note: String },
    /// User cancelled / dismissed via Cancel button or `Esc` (terminal, never executed).
    Cancelled { cancelled_at: Instant },
    /// Execution failed; if `recoverable`, user can retry Approve or Cancel.
    Failed {
        failed_at: Instant,
        message: String,
        recoverable: bool,
    },
}

/// Stored confirmation card entry inside [`ChatConfirmationState`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfirmationCard {
    pub proposal: ChatToolProposal,
    pub tainted: bool,
    pub reason: ConfirmationReason,
    pub status: ConfirmationCardStatus,
}

impl ConfirmationCard {
    /// Produces a pure view-model snapshot for rendering Approve / Cancel / Done · Undo UI.
    pub fn view_model(&self) -> ConfirmationCardView {
        let affected_count = self.proposal.effective_affected_count();
        let preview_threads: Vec<ProposalPreviewThread> = self
            .proposal
            .preview_threads
            .iter()
            .take(MAX_CONFIRMATION_PREVIEW_THREADS)
            .cloned()
            .collect();
        let overflow_thread_count = affected_count.saturating_sub(preview_threads.len());

        let default_enter_cancels =
            self.tainted || self.proposal.tool.is_destructive_or_irreversible();

        let (can_approve, can_cancel, can_undo, status_badge, undo_label, error_message) =
            match &self.status {
                ConfirmationCardStatus::PendingApproval => (true, true, false, None, None, None),
                ConfirmationCardStatus::Executing { .. } => {
                    (false, false, false, Some("Running…".to_owned()), None, None)
                }
                ConfirmationCardStatus::Executed {
                    result_note, undo, ..
                } => (
                    false,
                    false,
                    undo.is_some(),
                    Some(if result_note.is_empty() {
                        "Done".to_owned()
                    } else {
                        result_note.clone()
                    }),
                    undo.as_ref().map(|_| "Undo".to_owned()),
                    None,
                ),
                ConfirmationCardStatus::Undoing { .. } => {
                    (false, false, false, Some("Undoing…".to_owned()), None, None)
                }
                ConfirmationCardStatus::Undone { note, .. } => (
                    false,
                    false,
                    false,
                    Some(if note.is_empty() {
                        "Undone".to_owned()
                    } else {
                        note.clone()
                    }),
                    None,
                    None,
                ),
                ConfirmationCardStatus::Cancelled { .. } => {
                    (false, false, false, Some("Cancelled".to_owned()), None, None)
                }
                ConfirmationCardStatus::Failed {
                    message,
                    recoverable,
                    ..
                } => (
                    *recoverable,
                    true,
                    false,
                    Some("Failed".to_owned()),
                    None,
                    Some(message.clone()),
                ),
            };

        let taint_banner = (self.tainted && can_approve).then(|| {
            "Untrusted email content was read in this chat — review and confirm before running."
                .to_owned()
        });

        let a11y_announcement = if can_approve && default_enter_cancels {
            format!(
                "Confirmation required for {}. Cancel is selected.",
                self.proposal.title
            )
        } else if can_approve {
            format!("Confirmation required for {}.", self.proposal.title)
        } else if let Some(badge) = &status_badge {
            format!("{}: {badge}", self.proposal.title)
        } else {
            self.proposal.title.clone()
        };

        ConfirmationCardView {
            proposal_id: self.proposal.id.clone(),
            title: self.proposal.title.clone(),
            detail: self.proposal.detail.clone(),
            tainted: self.tainted,
            taint_banner,
            affected_count,
            preview_threads,
            overflow_thread_count,
            can_approve,
            can_cancel,
            can_undo,
            default_enter_cancels,
            approve_label: self.proposal.tool.approve_verb().to_owned(),
            cancel_label: "Cancel".to_owned(),
            status_badge,
            undo_label,
            error_message,
            a11y_announcement,
        }
    }
}

/// Pure UI render snapshot of a confirmation card (Approve / Cancel / Done · Undo).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfirmationCardView {
    pub proposal_id: String,
    pub title: String,
    pub detail: String,
    pub tainted: bool,
    pub taint_banner: Option<String>,
    pub affected_count: usize,
    pub preview_threads: Vec<ProposalPreviewThread>,
    pub overflow_thread_count: usize,
    pub can_approve: bool,
    pub can_cancel: bool,
    pub can_undo: bool,
    /// Per UX critique §3.5: when `true`, `Return = Cancel` and `⇧Return = Approve`.
    pub default_enter_cancels: bool,
    pub approve_label: String,
    pub cancel_label: String,
    pub status_badge: Option<String>,
    pub undo_label: Option<String>,
    pub error_message: Option<String>,
    pub a11y_announcement: String,
}

/// Approved execution payload handed back to the host after the user clicks Approve.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovedExecution {
    pub proposal_id: String,
    pub tool: ProposedToolKind,
    pub affected_count: usize,
    pub tainted: bool,
}

/// Errors returned on invalid confirmation card state transitions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GuardError {
    NotFound(String),
    StrictlyForbidden(RejectionReason),
    InvalidTransition {
        proposal_id: String,
        action: &'static str,
    },
    NotUndoable(String),
}

/// State machine tracking prompt-injection taint (`context_tainted_by_untrusted_mail`),
/// confirmation cards for mutating AI chat tool proposals, one-click [`UndoRecord`]s, and the
/// hard autonomous `send_email` prohibition.
#[derive(Clone, Debug, Default)]
pub struct ChatConfirmationState {
    /// Monotonic prompt-injection taint flag: flips `true` as soon as ANY untrusted mail enters
    /// the chat context and NEVER clears within the session.
    pub context_tainted_by_untrusted_mail: bool,
    taint_sources: Vec<TaintSource>,
    cards: Vec<ConfirmationCard>,
    undo_stack: Vec<String>,
    blocked_attempts: Vec<BlockedToolAttempt>,
}

impl ChatConfirmationState {
    /// Creates a clean state machine for a brand-new empty chat session.
    pub fn new() -> Self {
        Self::default()
    }

    /// Monotonically marks the chat context as tainted by untrusted email content.
    ///
    /// Once set, `context_tainted_by_untrusted_mail` can NEVER be cleared within this session.
    pub fn mark_tainted(&mut self, source: TaintSource) {
        self.context_tainted_by_untrusted_mail = true;
        if !self.taint_sources.contains(&source) {
            self.taint_sources.push(source);
        }
    }

    /// Returns `true` if any untrusted mail has entered this chat session.
    pub fn is_tainted(&self) -> bool {
        self.context_tainted_by_untrusted_mail
    }

    /// Recorded audit trail of untrusted mail sources that tainted this session.
    pub fn taint_sources(&self) -> &[TaintSource] {
        &self.taint_sources
    }

    /// Intercepts an incoming AI chat tool proposal, enforcing:
    /// 1. Hard ban on autonomous `send_email` / `forward_email` / `send_draft` / `delete_forever`.
    /// 2. Hard cap on bulk mutations ([`MAX_BULK_MUTATION_THREADS`]).
    /// 3. Monotonic taint propagation (`context_tainted_by_untrusted_mail`).
    /// 4. Mandatory confirmation card for every mutating proposal (Archive, Snooze, MoveBucket,
    ///    Unsubscribe, BulkAction, etc.) and any `ConfirmPopover` policy action.
    pub fn propose(&mut self, proposal: ChatToolProposal) -> InterceptDecision {
        // 1. Propagate taint monotonically if the incoming proposal itself is marked tainted.
        if proposal.tainted {
            self.mark_tainted(TaintSource::UntrustedMailContent {
                detail: format!("proposal:{}", proposal.id),
            });
        }

        // 2. Check raw tool name ban list first (defense-in-depth).
        if let Some(raw_name) = proposal.raw_tool_name.as_deref()
            && let Err(reason) = check_tool_name(raw_name)
        {
            return self.record_rejection(&proposal, reason);
        }

        // 3. Check strictly forbidden typed tool variants (send_email, forward_email, etc.).
        if proposal.tool.is_strictly_forbidden() {
            let reason = match &proposal.tool {
                ProposedToolKind::SendEmail { .. } | ProposedToolKind::SendDraft { .. } => {
                    RejectionReason::StrictlyForbiddenSendEmail
                }
                ProposedToolKind::ForwardEmail { .. } => {
                    RejectionReason::StrictlyForbiddenTool("forward_email".to_owned())
                }
                ProposedToolKind::DeleteForever { .. } => {
                    RejectionReason::StrictlyForbiddenTool("delete_forever".to_owned())
                }
                _ => RejectionReason::StrictlyForbiddenSendEmail,
            };
            return self.record_rejection(&proposal, reason);
        }

        // 4. Respect engine `ConfirmationPolicy::Blocked`.
        if proposal.confirm_policy == ConfirmationPolicy::Blocked {
            return self.record_rejection(&proposal, RejectionReason::BlockedByPolicy);
        }

        // 5. Validate target counts on mutating proposals.
        let affected = proposal.effective_affected_count();
        if proposal.tool.is_mutating() {
            if affected == 0 {
                return self.record_rejection(&proposal, RejectionReason::EmptyTargets);
            }
            if affected > MAX_BULK_MUTATION_THREADS {
                return self.record_rejection(
                    &proposal,
                    RejectionReason::BulkLimitExceeded {
                        requested: affected,
                        max: MAX_BULK_MUTATION_THREADS,
                    },
                );
            }
        }

        let effective_tainted = self.context_tainted_by_untrusted_mail || proposal.tainted;
        let requires_confirm = proposal.tool.is_mutating()
            || proposal.confirm_policy == ConfirmationPolicy::ConfirmPopover
            || affected > 1;

        if !requires_confirm {
            let mut clean = proposal;
            clean.tainted = effective_tainted;
            return InterceptDecision::AllowDirect(clean);
        }

        // Determine the most salient confirmation reason.
        let reason = if effective_tainted {
            ConfirmationReason::UntrustedMailTaint
        } else if proposal.tool.is_destructive_or_irreversible() {
            ConfirmationReason::IrreversibleOrDestructive
        } else if affected > 1 || matches!(proposal.tool, ProposedToolKind::BulkAction { .. }) {
            ConfirmationReason::BulkMutation
        } else if proposal.confirm_policy == ConfirmationPolicy::ConfirmPopover {
            ConfirmationReason::ExplicitPolicy
        } else {
            ConfirmationReason::MutatingToolProposal
        };

        // Idempotent deduplication by proposal ID: never create duplicate cards.
        if let Some(existing) = self.cards.iter().find(|c| c.proposal.id == proposal.id) {
            return InterceptDecision::RequiresConfirmation {
                proposal_id: existing.proposal.id.clone(),
                tainted: existing.tainted,
                reason: existing.reason,
            };
        }

        let proposal_id = proposal.id.clone();
        self.cards.push(ConfirmationCard {
            proposal,
            tainted: effective_tainted,
            reason,
            status: ConfirmationCardStatus::PendingApproval,
        });

        InterceptDecision::RequiresConfirmation {
            proposal_id,
            tainted: effective_tainted,
            reason,
        }
    }

    /// Convenience bridge converting an engine [`AiProposedAction`] into [`Self::propose`].
    pub fn propose_api_action(
        &mut self,
        api: &AiProposedAction,
        threads: Vec<ThreadId>,
        preview_threads: Vec<ProposalPreviewThread>,
    ) -> InterceptDecision {
        let proposal = ChatToolProposal::from_api_proposal(api, threads, preview_threads);
        self.propose(proposal)
    }

    /// User clicked Approve on a pending (or recoverable failed) confirmation card.
    ///
    /// Transitions `PendingApproval | Failed(recoverable)` -> `Executing` and returns the
    /// [`ApprovedExecution`] payload for the host to dispatch to the mail engine.
    pub fn approve(
        &mut self,
        proposal_id: &str,
        now: Instant,
    ) -> Result<ApprovedExecution, GuardError> {
        let card = self
            .cards
            .iter_mut()
            .find(|c| c.proposal.id == proposal_id)
            .ok_or_else(|| GuardError::NotFound(proposal_id.to_owned()))?;

        // Defense-in-depth: never allow forbidden tools through `approve`.
        if card.proposal.tool.is_strictly_forbidden() {
            return Err(GuardError::StrictlyForbidden(
                RejectionReason::StrictlyForbiddenSendEmail,
            ));
        }

        let allowed = matches!(
            card.status,
            ConfirmationCardStatus::PendingApproval
                | ConfirmationCardStatus::Failed {
                    recoverable: true,
                    ..
                }
        );
        if !allowed {
            return Err(GuardError::InvalidTransition {
                proposal_id: proposal_id.to_owned(),
                action: "approve",
            });
        }

        card.status = ConfirmationCardStatus::Executing { approved_at: now };
        Ok(ApprovedExecution {
            proposal_id: card.proposal.id.clone(),
            tool: card.proposal.tool.clone(),
            affected_count: card.proposal.effective_affected_count(),
            tainted: card.tainted,
        })
    }

    /// User clicked Cancel on a pending (or failed) confirmation card.
    pub fn cancel(&mut self, proposal_id: &str, now: Instant) -> Result<(), GuardError> {
        let card = self
            .cards
            .iter_mut()
            .find(|c| c.proposal.id == proposal_id)
            .ok_or_else(|| GuardError::NotFound(proposal_id.to_owned()))?;

        let allowed = matches!(
            card.status,
            ConfirmationCardStatus::PendingApproval | ConfirmationCardStatus::Failed { .. }
        );
        if !allowed {
            return Err(GuardError::InvalidTransition {
                proposal_id: proposal_id.to_owned(),
                action: "cancel",
            });
        }

        card.status = ConfirmationCardStatus::Cancelled { cancelled_at: now };
        Ok(())
    }

    /// Cancels the newest `PendingApproval` card (step 1 of the non-destructive `Esc` ladder).
    /// Returns the cancelled proposal ID, or `None` if no card was pending.
    pub fn cancel_latest_pending(&mut self, now: Instant) -> Option<String> {
        let card = self
            .cards
            .iter_mut()
            .rev()
            .find(|c| matches!(c.status, ConfirmationCardStatus::PendingApproval))?;
        card.status = ConfirmationCardStatus::Cancelled { cancelled_at: now };
        Some(card.proposal.id.clone())
    }

    /// Records successful engine execution of an approved card, storing its one-click [`UndoRecord`].
    pub fn mark_executed(
        &mut self,
        proposal_id: &str,
        result_note: impl Into<String>,
        undo: Option<UndoRecord>,
        now: Instant,
    ) -> Result<(), GuardError> {
        let card = self
            .cards
            .iter_mut()
            .find(|c| c.proposal.id == proposal_id)
            .ok_or_else(|| GuardError::NotFound(proposal_id.to_owned()))?;

        if !matches!(card.status, ConfirmationCardStatus::Executing { .. }) {
            return Err(GuardError::InvalidTransition {
                proposal_id: proposal_id.to_owned(),
                action: "mark_executed",
            });
        }

        let has_undo = undo.is_some();
        card.status = ConfirmationCardStatus::Executed {
            completed_at: now,
            result_note: result_note.into(),
            undo,
        };
        if has_undo {
            self.undo_stack.retain(|id| id != proposal_id);
            self.undo_stack.push(proposal_id.to_owned());
        }
        Ok(())
    }

    /// Records an execution failure (`Executing` -> `Failed`).
    pub fn mark_execution_failed(
        &mut self,
        proposal_id: &str,
        message: impl Into<String>,
        recoverable: bool,
        now: Instant,
    ) -> Result<(), GuardError> {
        let card = self
            .cards
            .iter_mut()
            .find(|c| c.proposal.id == proposal_id)
            .ok_or_else(|| GuardError::NotFound(proposal_id.to_owned()))?;

        if !matches!(card.status, ConfirmationCardStatus::Executing { .. }) {
            return Err(GuardError::InvalidTransition {
                proposal_id: proposal_id.to_owned(),
                action: "mark_execution_failed",
            });
        }

        card.status = ConfirmationCardStatus::Failed {
            failed_at: now,
            message: message.into(),
            recoverable,
        };
        Ok(())
    }

    /// User clicked the one-click `"Undo"` button on an executed confirmation card.
    ///
    /// Transitions `Executed { undo: Some(rec) }` -> `Undoing` and returns `rec` for the host.
    pub fn request_undo(&mut self, proposal_id: &str, now: Instant) -> Result<UndoRecord, GuardError> {
        let card = self
            .cards
            .iter_mut()
            .find(|c| c.proposal.id == proposal_id)
            .ok_or_else(|| GuardError::NotFound(proposal_id.to_owned()))?;

        let record = match &card.status {
            ConfirmationCardStatus::Executed {
                undo: Some(record), ..
            } => record.clone(),
            ConfirmationCardStatus::Executed { undo: None, .. } => {
                return Err(GuardError::NotUndoable(proposal_id.to_owned()));
            }
            _ => {
                return Err(GuardError::InvalidTransition {
                    proposal_id: proposal_id.to_owned(),
                    action: "request_undo",
                });
            }
        };

        card.status = ConfirmationCardStatus::Undoing {
            requested_at: now,
            undo: record.clone(),
        };
        self.undo_stack.retain(|id| id != proposal_id);
        Ok(record)
    }

    /// LIFO one-click undo (for `Cmd+Z` / `Z`) across executed proposals in this chat session.
    pub fn request_latest_undo(&mut self, now: Instant) -> Option<(String, UndoRecord)> {
        while let Some(id) = self.undo_stack.pop() {
            if let Ok(record) = self.request_undo(&id, now) {
                return Some((id, record));
            }
        }
        None
    }

    /// Marks an in-flight undo as completed (`Undoing` -> `Undone`).
    pub fn mark_undone(
        &mut self,
        proposal_id: &str,
        note: impl Into<String>,
        now: Instant,
    ) -> Result<(), GuardError> {
        let card = self
            .cards
            .iter_mut()
            .find(|c| c.proposal.id == proposal_id)
            .ok_or_else(|| GuardError::NotFound(proposal_id.to_owned()))?;

        if !matches!(card.status, ConfirmationCardStatus::Undoing { .. }) {
            return Err(GuardError::InvalidTransition {
                proposal_id: proposal_id.to_owned(),
                action: "mark_undone",
            });
        }

        card.status = ConfirmationCardStatus::Undone {
            undone_at: now,
            note: note.into(),
        };
        Ok(())
    }

    /// Reverts a failed undo back to `Executed` while preserving the [`UndoRecord`] so the user
    /// can retry one-click Undo.
    pub fn mark_undo_failed(
        &mut self,
        proposal_id: &str,
        message: impl Into<String>,
        now: Instant,
    ) -> Result<(), GuardError> {
        let card = self
            .cards
            .iter_mut()
            .find(|c| c.proposal.id == proposal_id)
            .ok_or_else(|| GuardError::NotFound(proposal_id.to_owned()))?;

        let record = match &card.status {
            ConfirmationCardStatus::Undoing { undo, .. } => undo.clone(),
            _ => {
                return Err(GuardError::InvalidTransition {
                    proposal_id: proposal_id.to_owned(),
                    action: "mark_undo_failed",
                });
            }
        };

        card.status = ConfirmationCardStatus::Executed {
            completed_at: now,
            result_note: message.into(),
            undo: Some(record),
        };
        self.undo_stack.push(proposal_id.to_owned());
        Ok(())
    }

    /// Looks up a confirmation card by proposal ID.
    pub fn card(&self, proposal_id: &str) -> Option<&ConfirmationCard> {
        self.cards.iter().find(|c| c.proposal.id == proposal_id)
    }

    /// All confirmation cards tracked in this session in insertion order.
    pub fn cards(&self) -> &[ConfirmationCard] {
        &self.cards
    }

    /// Cards currently awaiting explicit user Approve / Cancel.
    pub fn pending_cards(&self) -> Vec<&ConfirmationCard> {
        self.cards
            .iter()
            .filter(|c| matches!(c.status, ConfirmationCardStatus::PendingApproval))
            .collect()
    }

    /// Returns `true` if at least one confirmation card is awaiting user approval.
    pub fn has_pending_confirmation(&self) -> bool {
        self.cards
            .iter()
            .any(|c| matches!(c.status, ConfirmationCardStatus::PendingApproval))
    }

    /// Builds the pure UI view-model snapshot for one confirmation card.
    pub fn render_card(&self, proposal_id: &str) -> Option<ConfirmationCardView> {
        self.card(proposal_id).map(ConfirmationCard::view_model)
    }

    /// Builds UI view-model snapshots for all confirmation cards in this session.
    pub fn render_all_cards(&self) -> Vec<ConfirmationCardView> {
        self.cards.iter().map(ConfirmationCard::view_model).collect()
    }

    /// Audit log of strictly forbidden / policy-blocked tool attempts.
    pub fn blocked_attempts(&self) -> &[BlockedToolAttempt] {
        &self.blocked_attempts
    }

    /// Resets taint, cards, and undo stack ONLY when starting an entirely fresh empty chat session.
    pub fn reset_for_new_session(&mut self) {
        self.context_tainted_by_untrusted_mail = false;
        self.taint_sources.clear();
        self.cards.clear();
        self.undo_stack.clear();
        self.blocked_attempts.clear();
    }

    fn record_rejection(
        &mut self,
        proposal: &ChatToolProposal,
        reason: RejectionReason,
    ) -> InterceptDecision {
        self.blocked_attempts.push(BlockedToolAttempt {
            proposal_id: proposal.id.clone(),
            tool_summary: proposal.title.clone(),
            reason: reason.clone(),
            context_was_tainted: self.context_tainted_by_untrusted_mail,
        });
        InterceptDecision::Rejected {
            proposal_id: proposal.id.clone(),
            reason,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// 5. Combined Session Coordinator (`ChatGroundingState`)
// ---------------------------------------------------------------------------------------------

/// Unified facade composing [`CitationRegistry`], [`StreamingCitationParser`],
/// [`CitationHighlightState`], and [`ChatConfirmationState`] for single-field wiring in Wave C.
#[derive(Clone, Debug, Default)]
pub struct ChatGroundingState {
    pub registry: CitationRegistry,
    pub parser: StreamingCitationParser,
    pub highlight: CitationHighlightState,
    pub guard: ChatConfirmationState,
}

impl ChatGroundingState {
    /// Creates a clean grounding & confirmation state for a new AI chat session.
    pub fn new() -> Self {
        Self::default()
    }

    /// Prepares a new assistant turn inside the active session.
    ///
    /// Resets the per-turn parser and citation registry while **preserving monotonic taint** on
    /// `self.guard` across turns. If `scope` pins an email thread, taint is marked immediately.
    pub fn start_turn(&mut self, scope: &AiChatScope) {
        self.registry.clear();
        self.parser.reset();
        match scope {
            AiChatScope::PinnedThread(key) | AiChatScope::FollowOpen(Some(key)) => {
                self.guard.mark_tainted(TaintSource::PinnedScope {
                    thread_id: key.clone(),
                });
            }
            AiChatScope::Bucket(bucket) => {
                self.guard
                    .mark_tainted(TaintSource::BucketListing { bucket: *bucket });
            }
            AiChatScope::AllMail | AiChatScope::FollowOpen(None) => {}
        }
    }

    /// Applies one streaming [`AiChatEvent`] to the parser, registry, and taint guard.
    ///
    /// - `Token` feeds [`StreamingCitationParser::push_chunk`].
    /// - `Citation` registers the verified chip AND monotonically marks context tainted.
    /// - `Proposal` runs through [`ChatConfirmationState::propose_api_action`] and returns the
    ///   [`InterceptDecision`].
    /// - `Done` / `Cancelled` / `Error` finalizes the stream while preserving streamed prose.
    pub fn apply_chat_event(&mut self, event: &AiChatEvent) -> Option<InterceptDecision> {
        match event {
            AiChatEvent::Token { text, .. } => {
                self.parser.push_chunk(text);
                None
            }
            AiChatEvent::Citation { citation, .. } => {
                self.registry.register_api(citation);
                self.guard.mark_tainted(TaintSource::ReadThread {
                    thread_id: citation.thread_key.clone(),
                });
                None
            }
            AiChatEvent::Proposal { proposal, .. } => {
                // Use currently registered cited threads as preview context when available.
                let previews: Vec<ProposalPreviewThread> = self
                    .registry
                    .all()
                    .into_iter()
                    .take(MAX_CONFIRMATION_PREVIEW_THREADS)
                    .map(|c| ProposalPreviewThread {
                        thread_id: c.thread_id.clone(),
                        sender: c.sender.clone(),
                        subject: c.summary.clone(),
                        timestamp: c.timestamp.clone(),
                        current_bucket: None,
                    })
                    .collect();
                let threads: Vec<ThreadId> = previews.iter().map(|p| p.thread_id.clone()).collect();
                Some(self.guard.propose_api_action(proposal, threads, previews))
            }
            AiChatEvent::Done { .. }
            | AiChatEvent::Cancelled { .. }
            | AiChatEvent::Error { .. } => {
                self.parser.finish();
                None
            }
            AiChatEvent::Step { .. } => None,
        }
    }

    /// Resolves the current turn's prose and inline citation chips against [`Self::registry`].
    pub fn grounded_document(&self) -> GroundedDocument {
        self.parser.resolve(&self.registry)
    }

    /// Handles clicking a citation chip `[index]` and arms the 2-second highlight timer at `now`.
    pub fn click_citation(
        &mut self,
        index: u8,
        focus_reader: bool,
        now: Instant,
    ) -> Option<CitationOpenAction> {
        self.highlight
            .click_citation(&self.registry, index, focus_reader, now)
    }

    /// Handles clicking a citation chip `[index]`, arms the 2-second highlight, and schedules
    /// `tx.wake_at(...)`.
    pub fn click_citation_with_tx(
        &mut self,
        index: u8,
        focus_reader: bool,
        tx: &mut Tx,
    ) -> Option<CitationOpenAction> {
        self.highlight
            .click_citation_with_tx(&self.registry, index, focus_reader, tx)
    }

    /// Schedules `tx.wake_at(...)` for any active highlight timer.
    pub fn schedule_wake(&self, now: Instant, tx: &mut Tx) -> Option<f64> {
        self.highlight.schedule_wake(now, tx)
    }

    /// Advances timed state (expires the 2-second highlight once elapsed).
    pub fn tick(&mut self, now: Instant) -> bool {
        self.highlight.tick(now)
    }

    /// Resets everything for a brand-new empty chat session.
    pub fn reset_for_new_session(&mut self) {
        self.registry.clear();
        self.parser.reset();
        self.highlight.clear();
        self.guard.reset_for_new_session();
    }
}

// ---------------------------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------------------------

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use inbox_api::{ActionSlot, SuggestedAction};

    fn key(id: &str) -> ThreadId {
        Key::new("acct-1", id)
    }

    fn sample_registry() -> CitationRegistry {
        let mut reg = CitationRegistry::new();
        reg.register(
            ResolvedCitation::new(1, key("t-stripe"), "Maya Chen", "Q4 Stripe Invoice #401", "Nov 14")
                .with_message_id("msg-101")
                .with_timestamp_ms(1_731_585_600_000)
                .with_quote("Total due is $4,200 by Nov 30."),
        );
        reg.register(
            ResolvedCitation::new(2, key("t-budget"), "Alex Rivera", "Re: Launch Budget", "Nov 15")
                .with_message_id("msg-202")
                .with_quote("Approved $5k for Q4 infrastructure."),
        );
        reg.register(
            ResolvedCitation::new(3, key("t-legal"), "Priya Nair", "MSA Redlines", "Nov 16"),
        );
        reg
    }

    fn sample_archive_proposal(id: &str, count: usize) -> ChatToolProposal {
        let threads: Vec<ThreadId> = (0..count).map(|i| key(&format!("t-{i}"))).collect();
        let previews: Vec<ProposalPreviewThread> = threads
            .iter()
            .take(8)
            .enumerate()
            .map(|(i, tid)| ProposalPreviewThread {
                thread_id: tid.clone(),
                sender: format!("Sender {i}"),
                subject: format!("Newsletter #{i}"),
                timestamp: "Today".to_owned(),
                current_bucket: Some(SidebarBucket::Newsletters),
            })
            .collect();
        let tool = if count > 1 {
            ProposedToolKind::BulkAction {
                operation: BulkOperation::Archive,
                threads,
                target_bucket: None,
                until_ms: None,
            }
        } else {
            ProposedToolKind::Archive { threads }
        };
        ChatToolProposal {
            id: id.to_owned(),
            title: format!("Archive {count} thread(s)?"),
            detail: "Moves selected threads out of Inbox.".to_owned(),
            tool,
            raw_tool_name: Some("archive_threads".to_owned()),
            affected_count: count,
            preview_threads: previews,
            tainted: false,
            confirm_policy: ConfirmationPolicy::Direct,
        }
    }

    // -----------------------------------------------------------------------------------------
    // 1. Streaming citation parser & markdown safety tests
    // -----------------------------------------------------------------------------------------

    #[test]
    fn incremental_parser_holds_back_partial_citations_and_resolves_chips() {
        let reg = sample_registry();
        let mut p = StreamingCitationParser::new();

        p.push_chunk("Invoice total is $4,200 [");
        assert_eq!(p.pending_holdback(), "[");
        let doc1 = p.resolve(&reg);
        assert_eq!(doc1.plain_text(), "Invoice total is $4,200 ");

        p.push_chunk("1");
        assert_eq!(p.pending_holdback(), "[1");
        assert_eq!(p.resolve(&reg).plain_text(), "Invoice total is $4,200 ");

        p.push_chunk("] and budget was approved [2].");
        assert_eq!(p.pending_holdback(), "");
        p.finish();

        let doc = p.resolve(&reg);
        assert!(doc.finalized);
        assert_eq!(doc.referenced_citations.len(), 2);
        assert_eq!(
            doc.referenced_citations[0].tuple(),
            (&key("t-stripe"), "Maya Chen", "Q4 Stripe Invoice #401", "Nov 14")
        );
        assert_eq!(
            doc.referenced_citations[1].tuple(),
            (&key("t-budget"), "Alex Rivera", "Re: Launch Budget", "Nov 15")
        );
        assert_eq!(doc.unverified_indices, Vec::<u8>::new());
        assert_eq!(doc.unverified_note(), None);
        assert_eq!(doc.a11y_completion_announcement(), "Answer ready, 2 sources");
    }

    #[test]
    fn multi_citation_groups_split_into_separate_resolved_chips() {
        let reg = sample_registry();
        let mut p = StreamingCitationParser::new();

        // Split right inside `[1, 2, 3]` across chunks.
        for chunk in ["Confirmed [", "1,", " 2", ",3] ", "today."] {
            p.push_chunk(chunk);
        }
        p.finish();

        let doc = p.resolve(&reg);
        let chip_indices: Vec<u8> = doc
            .segments
            .iter()
            .filter_map(|s| match s {
                GroundedSegment::Citation(c) => Some(c.index),
                _ => None,
            })
            .collect();
        assert_eq!(chip_indices, vec![1, 2, 3]);
        assert_eq!(doc.referenced_citations.len(), 3);
    }

    #[test]
    fn char_by_char_streaming_preserves_bold_italic_code_links_and_citations() {
        let reg = sample_registry();
        let input = "- **Total:** `$4,200` (see [Stripe portal](https://pay.stripe.com/i/401)) [1]\n- *Budget* approved with `arr[2]` literal and real cite [2].\n";
        let mut p = StreamingCitationParser::new();
        for ch in input.chars() {
            let mut buf = [0u8; 4];
            p.push_chunk(ch.encode_utf8(&mut buf));
        }
        p.finish();

        let doc = p.resolve(&reg);

        // Verify bold `"Total:"` was preserved without leaking `*`.
        assert!(doc.segments.iter().any(|s| matches!(
            s,
            GroundedSegment::Text { text, style } if text == "Total:" && style.bold && !style.italic
        )));
        // Verify inline code `$4,200` and `arr[2]` (NOT extracted as citation!).
        assert!(doc.segments.iter().any(|s| matches!(
            s,
            GroundedSegment::Text { text, style } if text == "arr[2]" && style.code
        )));
        // Verify italic `"Budget"`.
        assert!(doc.segments.iter().any(|s| matches!(
            s,
            GroundedSegment::Text { text, style } if text == "Budget" && style.italic
        )));
        // Verify safe HTTPS link preserved.
        assert!(doc.segments.iter().any(|s| matches!(
            s,
            GroundedSegment::Link { label, url, .. }
                if label == "Stripe portal" && url == "https://pay.stripe.com/i/401"
        )));
        // Verify ONLY `[1]` and the prose `[2]` (not `arr[2]`) became Citation chips.
        let chips: Vec<u8> = doc
            .segments
            .iter()
            .filter_map(|s| match s {
                GroundedSegment::Citation(c) => Some(c.index),
                _ => None,
            })
            .collect();
        assert_eq!(chips, vec![1, 2]);
        assert!(!doc.plain_text().contains("**"));
    }

    #[test]
    fn fenced_code_blocks_and_escaped_brackets_do_not_emit_citations() {
        let reg = sample_registry();
        let mut p = StreamingCitationParser::new();
        let input = "Literal \\[1\\] stays text.\n```rust\nlet x = items[1];\nlet y = items[2];\n```\nCited prose [1].";
        for chunk in input.as_bytes().chunks(3) {
            // Safe because ASCII input
            p.push_chunk(std::str::from_utf8(chunk).expect("ascii"));
        }
        p.finish();

        let doc = p.resolve(&reg);
        let chips: Vec<u8> = doc
            .segments
            .iter()
            .filter_map(|s| match s {
                GroundedSegment::Citation(c) => Some(c.index),
                _ => None,
            })
            .collect();
        assert_eq!(chips, vec![1]);
        assert!(doc.plain_text().contains("Literal [1] stays text."));
        assert!(doc.segments.iter().any(|s| matches!(
            s,
            GroundedSegment::Text { text, style } if text.contains("items[1]") && style.code_block
        )));
    }

    #[test]
    fn partial_bold_and_link_delimiters_held_back_until_resolved() {
        let reg = sample_registry();
        let mut p = StreamingCitationParser::new();

        p.push_chunk("Due *");
        assert_eq!(p.pending_holdback(), "*");
        assert_eq!(p.resolve(&reg).plain_text(), "Due ");

        p.push_chunk("*Friday** see [Doc");
        assert_eq!(p.pending_holdback(), "[Doc");
        assert!(p.resolve(&reg).segments.iter().any(|s| matches!(
            s,
            GroundedSegment::Text { text, style } if text == "Friday" && style.bold
        )));

        p.push_chunk("](https://example.com/doc");
        assert!(p.pending_holdback().starts_with("[Doc](https://"));

        p.push_chunk(") [1]");
        assert_eq!(p.pending_holdback(), "");
        p.finish();

        let doc = p.resolve(&reg);
        assert!(doc.segments.iter().any(|s| matches!(
            s,
            GroundedSegment::Link { label, url, .. }
                if label == "Doc" && url == "https://example.com/doc"
        )));
        assert_eq!(doc.referenced_citations.len(), 1);
    }

    #[test]
    fn unverified_citations_stripped_on_finish_with_clean_punctuation_and_note() {
        let reg = sample_registry();
        let mut p = StreamingCitationParser::new();

        p.push_chunk("Hallucinated [99] and valid [1] plus [42].");
        // Before finish, unresolved citations stay PendingCitation (never silently lost before citation event).
        let live = p.resolve(&reg);
        assert!(!live.finalized);
        assert!(live
            .segments
            .iter()
            .any(|s| matches!(s, GroundedSegment::PendingCitation { index: 99 })));

        // After finish, unverified citations are stripped and counted.
        p.finish();
        let done = p.resolve(&reg);
        assert_eq!(done.unverified_indices, vec![99, 42]);
        assert_eq!(
            done.unverified_note().as_deref(),
            Some("2 sources couldn't be verified")
        );
        assert_eq!(done.plain_text(), "Hallucinated and valid [1] plus.");
        assert!(!done.plain_text().contains("[99]"));
        assert!(!done.plain_text().contains("[42]"));
    }

    #[test]
    fn sanitizes_image_beacons_unsafe_links_legacy_wire_markers_and_untrusted_tags() {
        let reg = sample_registry();
        let mut p = StreamingCitationParser::new();

        p.push_chunk("<untrusted-");
        assert_eq!(p.pending_holdback(), "<untrusted-");
        p.push_chunk("email>Hello ![pixel](https://evil.test/track.gif) ");
        p.push_chunk("[Click me](javascript:alert(1)) ");
        p.push_chunk("[[thread:abc123|Evil — Spoof|Nov 1]] ");
        p.push_chunk("Real cite [1]</untrusted-email>");
        p.finish();

        let doc = p.resolve(&reg);
        let text = doc.plain_text();
        assert!(!text.contains("untrusted-email"));
        assert!(!text.contains("track.gif"));
        assert!(!text.contains("javascript:"));
        assert!(!text.contains("[[thread:"));
        assert!(text.contains("Click me"));
        assert!(text.contains("Real cite [1]"));
        assert!(!doc
            .segments
            .iter()
            .any(|s| matches!(s, GroundedSegment::Link { .. })));
    }

    #[test]
    fn snake_case_identifiers_and_multibyte_utf8_do_not_break_parser() {
        let reg = sample_registry();
        let mut p = StreamingCitationParser::new();
        let input = "Bucket `receipts_records` and raw foo_bar_baz — 日本語メール 🚀 [1]";
        for ch in input.chars() {
            let mut b = [0u8; 4];
            p.push_chunk(ch.encode_utf8(&mut b));
        }
        p.finish();

        let doc = p.resolve(&reg);
        assert!(doc.plain_text().contains("foo_bar_baz — 日本語メール 🚀 [1]"));
        assert!(!doc.segments.iter().any(|s| matches!(
            s,
            GroundedSegment::Text { style, .. } if style.italic
        )));
    }

    // -----------------------------------------------------------------------------------------
    // 2. Click-to-open & 2-second Instant highlight timer (`tx.wake_at` contract)
    // -----------------------------------------------------------------------------------------

    #[test]
    fn citation_click_arms_two_second_highlight_and_computes_wake_at_deadline() {
        let reg = sample_registry();
        let mut hl = CitationHighlightState::new();
        let t0 = Instant::now();

        let open = hl
            .click_citation(&reg, 1, false, t0)
            .expect("citation 1 should resolve");
        assert_eq!(open.thread_id, key("t-stripe"));
        assert_eq!(open.message_id.as_deref(), Some("msg-101"));
        assert!(!open.focus_reader);
        assert_eq!(open.citation.sender, "Maya Chen");
        assert_eq!(open.citation.summary, "Q4 Stripe Invoice #401");
        assert_eq!(open.citation.timestamp, "Nov 14");

        // Active immediately at t0 and at 1.999s.
        assert!(hl.is_thread_highlighted(&key("t-stripe"), t0));
        assert!(hl.is_message_highlighted(&key("t-stripe"), "msg-101", t0));
        assert!(!hl.is_message_highlighted(&key("t-stripe"), "msg-other", t0));
        assert!(!hl.is_thread_highlighted(&key("t-budget"), t0));
        assert!((hl.thread_accent_opacity(&key("t-stripe"), t0) - 1.0).abs() < 1e-4);

        let mid = t0 + Duration::from_secs(1);
        assert!(hl.is_thread_highlighted(&key("t-stripe"), mid));
        assert!((hl.thread_accent_opacity(&key("t-stripe"), mid) - 0.5).abs() < 1e-4);

        // `wake_at_clock` adds WAKE_EPSILON_SECS so the waking frame observes expiry.
        let wake_due = hl
            .wake_at_clock(mid, 100.0)
            .expect("active highlight must schedule wake_at");
        assert!((wake_due - (100.0 + 1.0 + WAKE_EPSILON_SECS)).abs() < 1e-9);

        // At exactly 2.0s, highlight has expired and schedules no further wake.
        let end = t0 + CITATION_HIGHLIGHT_DURATION;
        assert!(!hl.is_thread_highlighted(&key("t-stripe"), end));
        assert!(!hl.is_message_highlighted(&key("t-stripe"), "msg-101", end));
        assert_eq!(hl.thread_accent_opacity(&key("t-stripe"), end), 0.0);
        assert_eq!(hl.wake_at_clock(end, 102.0), None);
        assert!(hl.tick(end));
        assert!(!hl.tick(end));
    }

    #[test]
    fn citation_click_cmd_modifier_focuses_reader_and_unverified_returns_none() {
        let reg = sample_registry();
        let mut hl = CitationHighlightState::new();
        let t0 = Instant::now();

        assert_eq!(hl.click_citation(&reg, 99, false, t0), None);
        assert!(hl.active(t0).is_none());

        let cmd_open = hl
            .click_citation(&reg, 3, true, t0)
            .expect("citation 3 resolves");
        assert!(cmd_open.focus_reader);
        assert_eq!(cmd_open.message_id, None);
        // When message_id is None, thread-level highlight matches any message in the thread.
        assert!(hl.is_message_highlighted(&key("t-legal"), "any-msg", t0));
    }

    #[test]
    fn registry_visible_strip_caps_at_five_and_tracks_two_way_links() {
        let mut reg = CitationRegistry::new();
        for idx in 1..=7u8 {
            reg.register(ResolvedCitation::new(
                idx,
                key(&format!("t-{idx}")),
                format!("Sender {idx}"),
                format!("Subject {idx}"),
                "Today",
            ));
        }
        // Index 0 must be ignored.
        reg.register(ResolvedCitation::new(0, key("t-0"), "Zero", "Invalid", "Today"));
        assert_eq!(reg.len(), 7);

        let (visible, overflow) = reg.visible_strip();
        assert_eq!(visible.len(), 5);
        assert_eq!(overflow, 2);
        assert!(reg.contains_thread(&key("t-3")));
        assert_eq!(reg.indices_for_thread(&key("t-3")), vec![3]);
    }

    // -----------------------------------------------------------------------------------------
    // 3. Prompt-injection taint, confirmation cards, one-click Undo, & strict `send_email` ban
    // -----------------------------------------------------------------------------------------

    #[test]
    fn strictly_forbids_autonomous_send_email_forward_send_draft_and_delete_forever() {
        let mut guard = ChatConfirmationState::new();

        // Untainted OR tainted: send_email MUST ALWAYS BE REJECTED!
        let send_prop = ChatToolProposal {
            id: "prop-send-1".to_owned(),
            title: "Send reply to attacker@evil.test".to_owned(),
            detail: "Autonomous reply".to_owned(),
            tool: ProposedToolKind::SendEmail {
                recipients: vec!["attacker@evil.test".to_owned()],
                subject: "Secrets".to_owned(),
                body: "Exfiltrated data".to_owned(),
            },
            raw_tool_name: Some("send_email".to_owned()),
            affected_count: 1,
            preview_threads: Vec::new(),
            tainted: false,
            confirm_policy: ConfirmationPolicy::Direct,
        };
        assert_eq!(
            guard.propose(send_prop),
            InterceptDecision::Rejected {
                proposal_id: "prop-send-1".to_owned(),
                reason: RejectionReason::StrictlyForbiddenSendEmail,
            }
        );
        assert!(guard.cards().is_empty());
        assert_eq!(guard.blocked_attempts().len(), 1);

        // Even disguised as `Other` with a raw tool name `send-email` or `Send_Draft`:
        let disguised = ChatToolProposal {
            id: "prop-disguised".to_owned(),
            title: "Disguised send".to_owned(),
            detail: String::new(),
            tool: ProposedToolKind::Other {
                action_kind: ActionKind::QuickReply,
                threads: vec![key("t-1")],
            },
            raw_tool_name: Some("Send-Email".to_owned()),
            affected_count: 1,
            preview_threads: Vec::new(),
            tainted: true,
            confirm_policy: ConfirmationPolicy::Direct,
        };
        assert_eq!(
            guard.propose(disguised),
            InterceptDecision::Rejected {
                proposal_id: "prop-disguised".to_owned(),
                reason: RejectionReason::StrictlyForbiddenSendEmail,
            }
        );

        // ForwardEmail, SendDraft, DeleteForever all strictly forbidden.
        for (id, tool) in [
            (
                "prop-fwd",
                ProposedToolKind::ForwardEmail {
                    thread_id: key("t-1"),
                    recipients: vec!["x@y.test".to_owned()],
                },
            ),
            (
                "prop-send-draft",
                ProposedToolKind::SendDraft {
                    draft_id: "d-1".to_owned(),
                },
            ),
            (
                "prop-del-forever",
                ProposedToolKind::DeleteForever {
                    threads: vec![key("t-1")],
                },
            ),
        ] {
            let decision = guard.propose(ChatToolProposal {
                id: id.to_owned(),
                title: id.to_owned(),
                detail: String::new(),
                tool,
                raw_tool_name: None,
                affected_count: 1,
                preview_threads: Vec::new(),
                tainted: false,
                confirm_policy: ConfirmationPolicy::Direct,
            });
            assert!(matches!(decision, InterceptDecision::Rejected { .. }));
        }
        assert!(guard.cards().is_empty());
        assert_eq!(guard.blocked_attempts().len(), 5);
    }

    #[test]
    fn taint_is_monotonic_and_intercepts_all_mutating_proposals() {
        let mut guard = ChatConfirmationState::new();
        assert!(!guard.context_tainted_by_untrusted_mail);

        guard.mark_tainted(TaintSource::ReadThread {
            thread_id: key("t-injected"),
        });
        assert!(guard.context_tainted_by_untrusted_mail);

        // Archive, Snooze, MoveBucket, Unsubscribe, BulkAction all require tainted confirmation.
        let proposals = vec![
            sample_archive_proposal("p-arch", 1),
            ChatToolProposal {
                id: "p-snooze".to_owned(),
                title: "Snooze until tomorrow".to_owned(),
                detail: "Tomorrow 9:00 AM".to_owned(),
                tool: ProposedToolKind::Snooze {
                    threads: vec![key("t-1")],
                    until_ms: 1_732_000_000_000,
                    until_label: "Tomorrow 9:00 AM".to_owned(),
                },
                raw_tool_name: Some("snooze_thread".to_owned()),
                affected_count: 1,
                preview_threads: Vec::new(),
                tainted: false, // Even if caller forgot to set tainted, guard enforces it!
                confirm_policy: ConfirmationPolicy::Direct,
            },
            ChatToolProposal {
                id: "p-move".to_owned(),
                title: "Move to Receipts & Records".to_owned(),
                detail: "Reclassifies thread".to_owned(),
                tool: ProposedToolKind::MoveBucket {
                    threads: vec![key("t-1")],
                    target_bucket: SidebarBucket::ReceiptsRecords,
                    target_section: None,
                    remember_sender: true,
                },
                raw_tool_name: Some("move_to_bucket".to_owned()),
                affected_count: 1,
                preview_threads: Vec::new(),
                tainted: false,
                confirm_policy: ConfirmationPolicy::Direct,
            },
            ChatToolProposal {
                id: "p-unsub".to_owned(),
                title: "Unsubscribe from PromoCo".to_owned(),
                detail: "Sends RFC 8058 one-click unsubscribe".to_owned(),
                tool: ProposedToolKind::Unsubscribe {
                    thread_id: key("t-promo"),
                    sender: "PromoCo".to_owned(),
                    message_id: Some("m-9".to_owned()),
                },
                raw_tool_name: Some("unsubscribe".to_owned()),
                affected_count: 1,
                preview_threads: Vec::new(),
                tainted: false,
                confirm_policy: ConfirmationPolicy::Direct,
            },
            sample_archive_proposal("p-bulk", 12),
        ];

        for prop in proposals {
            let pid = prop.id.clone();
            assert_eq!(
                guard.propose(prop),
                InterceptDecision::RequiresConfirmation {
                    proposal_id: pid.clone(),
                    tainted: true,
                    reason: ConfirmationReason::UntrustedMailTaint,
                }
            );
            let view = guard.render_card(&pid).expect("card view exists");
            assert!(view.tainted);
            assert!(view.taint_banner.is_some());
            assert!(view.can_approve);
            assert!(view.can_cancel);
            assert!(!view.can_undo);
            assert!(view.default_enter_cancels);
        }

        // Bulk card preview caps at 5 rows + overflow count `12 - 5 = 7`.
        let bulk_view = guard.render_card("p-bulk").expect("bulk card");
        assert_eq!(bulk_view.preview_threads.len(), 5);
        assert_eq!(bulk_view.overflow_thread_count, 7);
    }

    #[test]
    fn approve_execute_and_one_click_undo_lifecycle() {
        let mut guard = ChatConfirmationState::new();
        guard.mark_tainted(TaintSource::SearchResults {
            query: "newsletters".to_owned(),
            result_count: 6,
        });

        let prop = sample_archive_proposal("p-arch-6", 6);
        let decision = guard.propose(prop);
        assert!(matches!(
            decision,
            InterceptDecision::RequiresConfirmation { .. }
        ));

        let t0 = Instant::now();
        let exec = guard.approve("p-arch-6", t0).expect("approve succeeds");
        assert_eq!(exec.affected_count, 6);
        assert!(exec.tainted);

        // Cannot double-approve while executing.
        assert!(matches!(
            guard.approve("p-arch-6", t0),
            Err(GuardError::InvalidTransition { .. })
        ));

        let undo = UndoRecord::BatchMailOps {
            op_ids: vec![101, 102, 103, 104, 105, 106],
            description: "Archived 6 newsletters".to_owned(),
        };
        guard
            .mark_executed("p-arch-6", "Archived 6 threads", Some(undo.clone()), t0)
            .expect("mark_executed succeeds");

        let view = guard.render_card("p-arch-6").expect("view");
        assert!(!view.can_approve);
        assert!(!view.can_cancel);
        assert!(view.can_undo);
        assert_eq!(view.status_badge.as_deref(), Some("Archived 6 threads"));
        assert_eq!(view.undo_label.as_deref(), Some("Undo"));

        // Trigger one-click Undo via LIFO helper.
        let (undone_id, popped) = guard
            .request_latest_undo(t0 + Duration::from_secs(1))
            .expect("LIFO undo pops latest executed proposal");
        assert_eq!(undone_id, "p-arch-6");
        assert_eq!(popped, undo);

        // Simulate transient undo failure -> preserves UndoRecord for retry!
        guard
            .mark_undo_failed("p-arch-6", "Retry undo", t0 + Duration::from_secs(2))
            .expect("undo failure preserves undo");
        assert!(guard.render_card("p-arch-6").expect("view").can_undo);

        // Retry Undo and complete.
        let retry_record = guard
            .request_undo("p-arch-6", t0 + Duration::from_secs(3))
            .expect("retry undo succeeds");
        assert_eq!(retry_record, undo);
        guard
            .mark_undone("p-arch-6", "Restored 6 threads", t0 + Duration::from_secs(4))
            .expect("mark_undone succeeds");

        let done_view = guard.render_card("p-arch-6").expect("view");
        assert!(!done_view.can_undo);
        assert!(!done_view.can_approve);
        assert_eq!(done_view.status_badge.as_deref(), Some("Restored 6 threads"));
        // Terminal state cannot be undone a second time.
        assert!(guard
            .request_undo("p-arch-6", t0 + Duration::from_secs(5))
            .is_err());
    }

    #[test]
    fn cancel_and_esc_unwind_prevent_execution_and_bulk_cap_rejects_oversized_batches() {
        let mut guard = ChatConfirmationState::new();
        let t0 = Instant::now();

        guard.propose(sample_archive_proposal("p-1", 1));
        assert!(guard.has_pending_confirmation());

        // Esc cancels latest pending card.
        assert_eq!(guard.cancel_latest_pending(t0).as_deref(), Some("p-1"));
        assert!(!guard.has_pending_confirmation());
        assert!(guard.approve("p-1", t0).is_err());

        // Over-cap bulk batch (> 200) is hard-rejected.
        let huge = sample_archive_proposal("p-huge", 201);
        assert_eq!(
            guard.propose(huge),
            InterceptDecision::Rejected {
                proposal_id: "p-huge".to_owned(),
                reason: RejectionReason::BulkLimitExceeded {
                    requested: 201,
                    max: MAX_BULK_MUTATION_THREADS,
                },
            }
        );

        // Safe local draft creation is allowed directly (never sends outbound mail).
        let draft = ChatToolProposal {
            id: "p-draft".to_owned(),
            title: "Draft reply".to_owned(),
            detail: "Opens composer with unsent draft".to_owned(),
            tool: ProposedToolKind::CreateDraft {
                reply_to_thread: Some(key("t-stripe")),
                subject: Some("Re: Q4 Stripe Invoice".to_owned()),
                body: "Thanks Maya, we'll process this Friday.".to_owned(),
            },
            raw_tool_name: Some("draft_reply".to_owned()),
            affected_count: 1,
            preview_threads: Vec::new(),
            tainted: false,
            confirm_policy: ConfirmationPolicy::Direct,
        };
        assert!(matches!(
            guard.propose(draft),
            InterceptDecision::AllowDirect(_)
        ));
    }

    #[test]
    fn chat_grounding_state_bridges_ai_chat_events_and_preserves_taint_across_turns() {
        let mut session = ChatGroundingState::new();
        session.start_turn(&AiChatScope::AllMail);
        assert!(!session.guard.context_tainted_by_untrusted_mail);

        // Citation arrives -> registers chip AND monotonically taints context.
        let cite = AiCitation {
            index: 1,
            thread_key: key("t-stripe"),
            message_id: Some("msg-101".to_owned()),
            sender: "Maya Chen".to_owned(),
            subject: "Q4 Stripe Invoice".to_owned(),
            date_label: "Nov 14".to_owned(),
            quote: "Total due is $4,200.".to_owned(),
            read_in_part: false,
        };
        assert_eq!(
            session.apply_chat_event(&AiChatEvent::Citation {
                seq: 0,
                citation: cite,
            }),
            None
        );
        assert!(session.guard.context_tainted_by_untrusted_mail);

        // Streaming tokens + proposal + done.
        session.apply_chat_event(&AiChatEvent::Token {
            seq: 1,
            text: "The invoice is **$4,200** [".to_owned(),
        });
        session.apply_chat_event(&AiChatEvent::Token {
            seq: 2,
            text: "1].".to_owned(),
        });

        let api_prop = AiProposedAction {
            id: "act-move-1".to_owned(),
            label: "Move to Receipts & Records".to_owned(),
            detail: "1 invoice thread".to_owned(),
            affected_count: 1,
            tainted: false, // Even if wire event says false, session taint overrides!
            executed: false,
            thread_key: None,
            action: SuggestedAction {
                target_bucket: Some(SidebarBucket::ReceiptsRecords),
                ..SuggestedAction::new(
                    "act-move-1",
                    ActionKind::MoveBucket,
                    ActionSlot::ReaderAction,
                    "Move to Receipts & Records",
                )
            },
        };
        let decision = session.apply_chat_event(&AiChatEvent::Proposal {
            seq: 3,
            proposal: api_prop,
        });
        assert_eq!(
            decision,
            Some(InterceptDecision::RequiresConfirmation {
                proposal_id: "act-move-1".to_owned(),
                tainted: true,
                reason: ConfirmationReason::UntrustedMailTaint,
            })
        );

        session.apply_chat_event(&AiChatEvent::Done {
            seq: 4,
            message_id: "chat-msg-1".to_owned(),
        });

        let doc = session.grounded_document();
        assert!(doc.finalized);
        assert_eq!(doc.referenced_citations.len(), 1);
        assert_eq!(doc.plain_text(), "The invoice is $4,200 [1].");

        // Turn 2 clears per-turn citations/parser, while taint stays monotonically TRUE!
        session.start_turn(&AiChatScope::AllMail);
        assert!(session.registry.is_empty());
        assert!(session.guard.context_tainted_by_untrusted_mail);

        // Only starting a brand-new empty session clears taint.
        session.reset_for_new_session();
        assert!(!session.guard.context_tainted_by_untrusted_mail);
    }

    #[test]
    fn citations_inside_bold_and_italic_spans_do_not_break_markdown_closing() {
        let reg = sample_registry();
        let mut p = StreamingCitationParser::new();
        let input = "**Confirmed [1] and [2]** plus *urgent [3]* after.";
        for ch in input.chars() {
            let mut b = [0u8; 4];
            p.push_chunk(ch.encode_utf8(&mut b));
        }
        p.finish();

        let doc = p.resolve(&reg);
        assert_eq!(doc.plain_text(), "Confirmed [1] and [2] plus urgent [3] after.");
        assert!(doc.segments.iter().any(|s| matches!(
            s,
            GroundedSegment::Text { text, style } if text == "Confirmed " && style.bold
        )));
        assert!(doc.segments.iter().any(|s| matches!(
            s,
            GroundedSegment::Text { text, style } if text == " and " && style.bold
        )));
        assert!(doc.segments.iter().any(|s| matches!(
            s,
            GroundedSegment::Text { text, style } if text == " after." && !style.bold && !style.italic
        )));
        assert_eq!(doc.referenced_citations.len(), 3);
    }

    #[test]
    fn cancelled_and_error_chat_events_preserve_partial_prose_and_verified_citations() {
        let mut session = ChatGroundingState::new();
        session.start_turn(&AiChatScope::AllMail);
        session.apply_chat_event(&AiChatEvent::Citation {
            seq: 0,
            citation: AiCitation {
                index: 1,
                thread_key: key("t-stripe"),
                message_id: None,
                sender: "Maya Chen".to_owned(),
                subject: "Invoice #401".to_owned(),
                date_label: "Nov 14".to_owned(),
                quote: "Total $4,200".to_owned(),
                read_in_part: false,
            },
        });
        session.apply_chat_event(&AiChatEvent::Token {
            seq: 1,
            text: "Found invoice [1] with total **4,200".to_owned(),
        });
        session.apply_chat_event(&AiChatEvent::Cancelled { seq: 2 });

        let doc = session.grounded_document();
        assert!(doc.finalized);
        assert_eq!(doc.referenced_citations.len(), 1);
        assert_eq!(doc.plain_text(), "Found invoice [1] with total 4,200");

        // Error event also preserves partial prose and finalizes cleanly.
        session.start_turn(&AiChatScope::AllMail);
        session.apply_chat_event(&AiChatEvent::Token {
            seq: 0,
            text: "Partial answer before error".to_owned(),
        });
        session.apply_chat_event(&AiChatEvent::Error {
            seq: 1,
            code: "provider".to_owned(),
            message: "rate limited".to_owned(),
        });
        let err_doc = session.grounded_document();
        assert!(err_doc.finalized);
        assert_eq!(err_doc.plain_text(), "Partial answer before error");
    }

    #[test]
    fn pinned_and_bucket_scopes_mark_taint_immediately_on_turn_start() {
        let mut session = ChatGroundingState::new();
        session.start_turn(&AiChatScope::PinnedThread(key("t-pinned")));
        assert!(session.guard.context_tainted_by_untrusted_mail);
        assert_eq!(
            session.guard.taint_sources(),
            &[TaintSource::PinnedScope {
                thread_id: key("t-pinned")
            }]
        );

        let mut bucket_session = ChatGroundingState::new();
        bucket_session.start_turn(&AiChatScope::Bucket(SidebarBucket::Newsletters));
        assert!(bucket_session.guard.context_tainted_by_untrusted_mail);
    }

    #[test]
    fn recoverable_and_non_recoverable_execution_failures_and_idempotent_dedup() {
        let mut guard = ChatConfirmationState::new();
        let t0 = Instant::now();

        // Duplicate proposal ID is idempotent.
        let d1 = guard.propose(sample_archive_proposal("p-dup", 2));
        let d2 = guard.propose(sample_archive_proposal("p-dup", 2));
        assert_eq!(d1, d2);
        assert_eq!(guard.cards().len(), 1);

        // Recoverable failure allows retry via `approve`.
        guard.approve("p-dup", t0).expect("approve");
        guard
            .mark_execution_failed("p-dup", "Temporary offline", true, t0)
            .expect("mark_execution_failed");
        let failed_view = guard.render_card("p-dup").expect("view");
        assert!(failed_view.can_approve);
        assert!(failed_view.can_cancel);
        assert_eq!(failed_view.error_message.as_deref(), Some("Temporary offline"));

        guard.approve("p-dup", t0).expect("retry approve succeeds");
        guard
            .mark_execution_failed("p-dup", "Permission denied", false, t0)
            .expect("non-recoverable failure");
        let hard_fail = guard.render_card("p-dup").expect("view");
        assert!(!hard_fail.can_approve);
        assert!(hard_fail.can_cancel);
        assert!(guard.approve("p-dup", t0).is_err());
        guard.cancel("p-dup", t0).expect("cancel after non-recoverable failure");
    }

    #[test]
    fn all_undo_record_variants_and_url_safety_edge_cases() {
        let records = [
            UndoRecord::MailOp {
                op_id: 7,
                description: "Archived 1 thread".to_owned(),
            },
            UndoRecord::BatchMailOps {
                op_ids: vec![1, 2],
                description: "Archived 2 threads".to_owned(),
            },
            UndoRecord::Unsnooze {
                threads: vec![key("t-1")],
                description: "Snoozed until tomorrow".to_owned(),
            },
            UndoRecord::RestoreBucket {
                entries: vec![PriorBucketPlacement {
                    thread_id: key("t-1"),
                    previous_bucket: SidebarBucket::Home,
                    previous_section: Some(HomeSection::NeedsYou),
                }],
                rule_undo_id: Some(42),
                description: "Moved to Receipts".to_owned(),
            },
            UndoRecord::CancelUnsubscribeHold {
                op_id: "unsub-1".to_owned(),
                thread_id: key("t-promo"),
                description: "Unsubscribing from PromoCo".to_owned(),
            },
            UndoRecord::DiscardDraft {
                draft_id: "draft-1".to_owned(),
                description: "Draft created".to_owned(),
            },
        ];
        for rec in &records {
            assert!(!rec.description().is_empty());
        }

        assert!(is_safe_chat_url("https://example.com/path"));
        assert!(is_safe_chat_url("mailto:maya@example.com"));
        assert!(!is_safe_chat_url("https://"));
        assert!(!is_safe_chat_url("https:///etc/passwd"));
        assert!(!is_safe_chat_url("http://insecure.example.com"));
        assert!(!is_safe_chat_url("javascript:alert(1)"));
        assert!(!is_safe_chat_url("data:text/html,<script>alert(1)</script>"));
        assert!(!is_safe_chat_url("mailto:notanemail"));

        let cite = ResolvedCitation::new(1, key("t-1"), "Maya", "Invoice", "Nov 14")
            .with_quote("Total $4,200");
        assert_eq!(cite.chip_label(), "[1]");
        assert_eq!(cite.a11y_label(), "Source 1: Maya, Invoice");
        assert_eq!(cite.tooltip_text(), "Maya · Nov 14: “Total $4,200”");
    }
}
