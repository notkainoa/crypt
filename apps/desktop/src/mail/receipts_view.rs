//! Receipts & Records (`@bucket:records`) view-model, extraction/aggregation helpers, CSV export,
//! and understated Rune header/action primitives.
//!
//! Designed as a self-contained module for Wave C wiring into `Mail` and the list/reader surfaces:
//! - Deterministic extraction of merchant, signed monetary amount (exact integer minor units),
//!   order/invoice/confirmation reference numbers, and category (`Invoices`, `Orders`, `Travel`,
//!   `Tax/Legal`, `Other`) from Wave A `Summary` + `ThreadTriageRow` (plus optional full
//!   `ThreadTriage` / `ThreadSummary` facts and `crate::mail::glance`).
//! - Multi-currency rollups (never naively summing different currencies) and local-calendar month
//!   grouping via `inbox_core::LocalClock`.
//! - RFC 4180 CSV export helper (pure Rust, `wasm32`-clean) and quick copy-order-number action.
//! - Calm Rune UI primitives (`summary_header_strip`, `filter_chips_row`, `month_group_header`,
//!   `copy_order_button`, `record_meta_badge`) built on `theme::ink`, `theme::depth`, `theme::craft`,
//!   and `theme::ty` with zero `backdrop_blur` and zero coupling to `App`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use inbox_api::triage::{
    ActionKind, AplosJob, BUCKET_RECORDS, SidebarBucket, SuggestedAction, SummaryFact,
    ThreadTriage,
};
use inbox_api::{Key, Summary};
use inbox_core::{LocalClock, MailScope};
use rune::{
    Cursor, El, FileDialogOptions, Icon, TextStyle, Transition, Tx, col, el, icon, row, text,
};
use rune_kit::{Kit, glyphs};
use serde::{Deserialize, Serialize};

use crate::icons;
use crate::mail::glance::{self, BookingKind, Glance, Source as GlanceSource, TotalKind};
use crate::parts::tooltip;
use crate::theme::{self, depth, frame as f, ty, weight};

/// Canonical scope id for the Receipts & Records sidebar bucket (`"@bucket:records"`).
pub const RECORDS_BUCKET_SCOPE: &str = BUCKET_RECORDS;

/// Feedback duration (ms) for the quick copy-order-number button's "Copied" state.
pub const COPY_FEEDBACK_MS: i64 = 2_500;

/// Maximum numeric value accepted during monetary parsing (10^12 minor units = $10B) to prevent
/// order IDs or phone numbers from being misinterpreted as currency amounts.
const MAX_AMOUNT_MINOR_UNITS: i64 = 1_000_000_000_000;

/// Understated 16pt stroke glyph for CSV export (matches `apps/desktop/src/icons.rs` stroke spec).
pub static EXPORT_CSV_ICON: Icon = Icon {
    name: "inbox-export-csv",
    view: 16.0,
    body: r#"<path d="M8 2.5V10M5.25 7.5L8 10.25L10.75 7.5" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round" stroke-linejoin="round"/><path d="M2.75 10.5V12.25C2.75 12.8 3.2 13.25 3.75 13.25H12.25C12.8 13.25 13.25 12.8 13.25 12.25V10.5" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

const FULL_MONTH_NAMES: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

const SHORT_MONTH_NAMES: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Compact tabular numeral font for summary rollups and badges.
const CHIP_FONT: TextStyle = TextStyle::new(12.5, 480.0).lh(17.0);
const CHIP_COUNT_FONT: TextStyle = TextStyle::new(11.5, 450.0).lh(15.0).features("'tnum' 1");
const BADGE_FONT: TextStyle = TextStyle::new(12.0, 520.0).lh(16.0).features("'tnum' 1");

// -----------------------------------------------------------------------------
// Scope & Bucket Helpers
// -----------------------------------------------------------------------------

/// Returns `true` when `scope` is the `Receipts & Records` sidebar bucket (`@bucket:records`).
pub fn is_records_scope(scope: &MailScope) -> bool {
    SidebarBucket::from_scope(scope.mailbox_id()) == Some(SidebarBucket::ReceiptsRecords)
}

/// Returns `true` when `summary` belongs to the `Receipts & Records` bucket according to Wave A
/// triage placement or fallback list metadata.
pub fn belongs_to_records(summary: &Summary) -> bool {
    if let Some(triage) = summary.triage.as_ref() {
        return triage.bucket == SidebarBucket::ReceiptsRecords
            || triage.job == AplosJob::Record;
    }
    if summary.mailboxes.iter().any(|m| m == BUCKET_RECORDS) {
        return true;
    }
    summary.facts.category.eq_ignore_ascii_case("Receipts")
        || summary.facts.category.eq_ignore_ascii_case("Deliveries")
}

// -----------------------------------------------------------------------------
// Category & Filter Taxonomy
// -----------------------------------------------------------------------------

/// Sub-category assigned to a thread in the `Receipts & Records` bucket.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptCategory {
    Invoices,
    Orders,
    Travel,
    TaxLegal,
    #[default]
    Other,
}

impl ReceiptCategory {
    pub const ALL: [Self; 5] = [
        Self::Invoices,
        Self::Orders,
        Self::Travel,
        Self::TaxLegal,
        Self::Other,
    ];

    /// Stable machine slug used in keys, CSV exports, and persistence.
    pub fn slug(self) -> &'static str {
        match self {
            Self::Invoices => "invoices",
            Self::Orders => "orders",
            Self::Travel => "travel",
            Self::TaxLegal => "tax_legal",
            Self::Other => "other",
        }
    }

    /// Singular human-readable badge/CSV label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Invoices => "Invoice",
            Self::Orders => "Order",
            Self::Travel => "Travel",
            Self::TaxLegal => "Tax/Legal",
            Self::Other => "Receipt",
        }
    }

    /// Matching filter chip, or `None` for uncategorized (`Other`) records.
    pub fn filter(self) -> Option<ReceiptFilter> {
        match self {
            Self::Invoices => Some(ReceiptFilter::Invoices),
            Self::Orders => Some(ReceiptFilter::Orders),
            Self::Travel => Some(ReceiptFilter::Travel),
            Self::TaxLegal => Some(ReceiptFilter::TaxLegal),
            Self::Other => None,
        }
    }
}

/// Filter chips displayed in the `Receipts & Records` summary header strip.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptFilter {
    #[default]
    All,
    Invoices,
    Orders,
    Travel,
    TaxLegal,
}

impl ReceiptFilter {
    pub const ALL: [Self; 5] = [
        Self::All,
        Self::Invoices,
        Self::Orders,
        Self::Travel,
        Self::TaxLegal,
    ];

    /// Stable slug for Rune element keys and suggested filenames.
    pub fn slug(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Invoices => "invoices",
            Self::Orders => "orders",
            Self::Travel => "travel",
            Self::TaxLegal => "tax-legal",
        }
    }

    /// Human-readable chip label.
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Invoices => "Invoices",
            Self::Orders => "Orders",
            Self::Travel => "Travel",
            Self::TaxLegal => "Tax/Legal",
        }
    }

    /// Returns `true` when `category` should remain visible under this filter.
    pub fn matches(self, category: ReceiptCategory) -> bool {
        match self {
            Self::All => true,
            Self::Invoices => category == ReceiptCategory::Invoices,
            Self::Orders => category == ReceiptCategory::Orders,
            Self::Travel => category == ReceiptCategory::Travel,
            Self::TaxLegal => category == ReceiptCategory::TaxLegal,
        }
    }
}

/// Per-category record counts across the active period (before applying the active category chip),
/// so every filter chip displays its live hit count.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CategoryCounts {
    pub all: usize,
    pub invoices: usize,
    pub orders: usize,
    pub travel: usize,
    pub tax_legal: usize,
    pub other: usize,
}

impl CategoryCounts {
    pub fn bump(&mut self, category: ReceiptCategory) {
        self.all += 1;
        match category {
            ReceiptCategory::Invoices => self.invoices += 1,
            ReceiptCategory::Orders => self.orders += 1,
            ReceiptCategory::Travel => self.travel += 1,
            ReceiptCategory::TaxLegal => self.tax_legal += 1,
            ReceiptCategory::Other => self.other += 1,
        }
    }

    /// Count matching a specific filter chip.
    pub fn for_filter(self, filter: ReceiptFilter) -> usize {
        match filter {
            ReceiptFilter::All => self.all,
            ReceiptFilter::Invoices => self.invoices,
            ReceiptFilter::Orders => self.orders,
            ReceiptFilter::Travel => self.travel,
            ReceiptFilter::TaxLegal => self.tax_legal,
        }
    }

    /// Returns the category filters that should be shown in tabs and chips:
    /// `All` is always included first, followed by each specific category in canonical order
    /// (`Invoices`, `Orders`, `Travel`, `Tax/Legal`) whose count is greater than 0.
    pub fn visible_filters(self) -> Vec<ReceiptFilter> {
        ReceiptFilter::ALL
            .into_iter()
            .filter(|&f| f == ReceiptFilter::All || self.for_filter(f) > 0)
            .collect()
    }

    /// Resolves `selected` against live counts: keeps `selected` when it is `All` or still has
    /// at least one matching record, otherwise falls back to `ReceiptFilter::All`.
    pub fn effective_filter(self, selected: ReceiptFilter) -> ReceiptFilter {
        if selected == ReceiptFilter::All || self.for_filter(selected) > 0 {
            selected
        } else {
            ReceiptFilter::All
        }
    }
}

// -----------------------------------------------------------------------------
// Calendar Month & Period Filtering
// -----------------------------------------------------------------------------

/// Local calendar `(year, month)` bucket used to group receipts chronologically.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct YearMonth {
    pub year: i32,
    /// 1..=12
    pub month: u8,
}

impl YearMonth {
    /// Constructs a validated `YearMonth` (`month` in `1..=12`).
    pub fn new(year: i32, month: u8) -> Option<Self> {
        if (1..=12).contains(&month) {
            Some(Self { year, month })
        } else {
            None
        }
    }

    /// Converts a UTC epoch millisecond timestamp into its local calendar month via `clock`.
    pub fn from_ms(ms: i64, clock: &LocalClock) -> Self {
        let civil = clock.civil(ms);
        let year = i32::try_from(civil.year).unwrap_or(1970);
        let month = u8::try_from(civil.month).unwrap_or(1).clamp(1, 12);
        Self { year, month }
    }

    /// Preceding calendar month.
    pub fn prev(self) -> Self {
        if self.month <= 1 {
            Self {
                year: self.year.saturating_sub(1),
                month: 12,
            }
        } else {
            Self {
                year: self.year,
                month: self.month - 1,
            }
        }
    }

    /// Following calendar month.
    pub fn next(self) -> Self {
        if self.month >= 12 {
            Self {
                year: self.year.saturating_add(1),
                month: 1,
            }
        } else {
            Self {
                year: self.year,
                month: self.month + 1,
            }
        }
    }

    /// Full English month name (`"December"`).
    pub fn month_name(self) -> &'static str {
        let idx = usize::from(self.month.saturating_sub(1)).min(11);
        FULL_MONTH_NAMES[idx]
    }

    /// Abbreviated English month name (`"Dec"`).
    pub fn short_month_name(self) -> &'static str {
        let idx = usize::from(self.month.saturating_sub(1)).min(11);
        SHORT_MONTH_NAMES[idx]
    }

    /// Full heading label (e.g. `"December 2026"`).
    pub fn label(self) -> String {
        format!("{} {}", self.month_name(), self.year)
    }

    /// Compact heading label (e.g. `"Dec 2026"`).
    pub fn short_label(self) -> String {
        format!("{} {}", self.short_month_name(), self.year)
    }

    /// ISO-8601 month string (`"2026-12"`).
    pub fn iso(self) -> String {
        format!("{:04}-{:02}", self.year, self.month)
    }
}

/// Time-range filter for the Receipts & Records view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeriodFilter {
    /// Show all archived and current records (default for the filing-cabinet bucket).
    #[default]
    AllTime,
    /// Only records from `current_month`.
    ThisMonth,
    /// Only records from the month immediately before `current_month`.
    LastMonth,
    /// Only records from one specific calendar month.
    Month(YearMonth),
    /// Only records from one calendar year.
    Year(i32),
}

impl PeriodFilter {
    /// Returns `true` when `month` falls inside this period relative to `current_month`.
    pub fn matches(self, month: YearMonth, current_month: YearMonth) -> bool {
        match self {
            Self::AllTime => true,
            Self::ThisMonth => month == current_month,
            Self::LastMonth => month == current_month.prev(),
            Self::Month(target) => month == target,
            Self::Year(year) => month.year == year,
        }
    }

    /// Concise UI label for header strips and toggle pills.
    pub fn label(self, current_month: YearMonth) -> String {
        match self {
            Self::AllTime => "All dates".to_owned(),
            Self::ThisMonth => current_month.short_label(),
            Self::LastMonth => current_month.prev().short_label(),
            Self::Month(m) => m.short_label(),
            Self::Year(y) => format!("{y}"),
        }
    }

    /// Safe filename fragment for CSV export.
    pub fn filename_slug(self, current_month: YearMonth) -> String {
        match self {
            Self::AllTime => "all".to_owned(),
            Self::ThisMonth => current_month.iso(),
            Self::LastMonth => current_month.prev().iso(),
            Self::Month(m) => m.iso(),
            Self::Year(y) => format!("{y}"),
        }
    }
}

/// The clock civil dates are read on.
const UTC: LocalClock = LocalClock { now_ms: 0, offset_s: 0, zone: inbox_core::time::Zone::Fixed(0), hour12: false };

fn format_iso_date(ms: i64, clock: &LocalClock) -> String {
    let c = clock.civil(ms);
    format!("{:04}-{:02}-{:02}", c.year, c.month, c.day)
}

// -----------------------------------------------------------------------------
// Exact Currency & Amount Parsing + Multi-Currency Rollups
// -----------------------------------------------------------------------------

/// Standard ISO-4217 minor decimal digits for a currency code.
pub fn currency_minor_digits(code: &str) -> u8 {
    match code {
        "JPY" | "KRW" | "VND" | "CLP" | "ISK" => 0,
        "KWD" | "BHD" | "OMR" | "JOD" => 3,
        _ => 2,
    }
}

/// Currency symbol prefix for clean UI display, or `None` when the ISO code itself should be shown.
fn currency_prefix(code: &str) -> Option<&'static str> {
    match code {
        "USD" => Some("$"),
        "EUR" => Some("€"),
        "GBP" => Some("£"),
        "JPY" => Some("¥"),
        "KRW" => Some("₩"),
        "INR" => Some("₹"),
        "CAD" => Some("CA$"),
        "AUD" => Some("AU$"),
        "NZD" => Some("NZ$"),
        "HKD" => Some("HK$"),
        "SGD" => Some("S$"),
        "MXN" => Some("MX$"),
        "BRL" => Some("R$"),
        "CNY" => Some("CN¥"),
        _ => None,
    }
}

fn pow10_i64(digits: u8) -> i64 {
    match digits {
        0 => 1,
        1 => 10,
        2 => 100,
        3 => 1_000,
        _ => 100,
    }
}

fn insert_thousands_commas(whole: u64) -> String {
    let digits = whole.to_string();
    let len = digits.len();
    if len <= 3 {
        return digits;
    }
    let mut out = String::with_capacity(len + len / 3);
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Formats signed integer minor units into a tabular-friendly currency string (e.g. `"$1,248.40"`,
/// `"-$42.18"`, `"€189.00"`, `"¥12,800"`, `"CHF 85.00"`).
pub fn format_minor_units(currency: &str, minor_units: i64, minor_digits: u8) -> String {
    let neg = minor_units < 0;
    let abs = minor_units.unsigned_abs();
    let scale = pow10_i64(minor_digits) as u64;
    let whole = abs / scale;
    let frac = abs % scale;

    let number = if minor_digits == 0 {
        insert_thousands_commas(whole)
    } else {
        let width = usize::from(minor_digits);
        format!("{}.{:0width$}", insert_thousands_commas(whole), frac)
    };

    let sign = if neg { "-" } else { "" };
    if let Some(prefix) = currency_prefix(currency) {
        format!("{sign}{prefix}{number}")
    } else {
        format!("{sign}{currency} {number}")
    }
}

/// Parsed monetary value kept in exact integer minor units (e.g. cents for USD/EUR, yen for JPY)
/// to avoid floating-point rounding drift during monthly and multi-currency rollups.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MoneyAmount {
    /// Uppercase 3-letter ISO-4217 currency code (e.g. `"USD"`, `"EUR"`, `"GBP"`, `"JPY"`).
    pub currency: String,
    /// Signed amount in minor units of `currency` (negative for explicit refunds/credits).
    pub minor_units: i64,
    /// Fractional decimal digits for `currency` (`2` for USD/EUR/GBP, `0` for JPY/KRW, `3` for KWD).
    pub minor_digits: u8,
    /// Original matched snippet (e.g. `"$42.18"`, `"€1.234,50"`, `"12,800 JPY"`).
    pub raw: String,
    /// True when the record or formatting marks a refund/credit.
    pub is_refund: bool,
}

impl MoneyAmount {
    /// Constructs a normalized `MoneyAmount` for a 3-letter ISO code.
    pub fn new(currency: impl Into<String>, minor_units: i64, is_refund: bool) -> Self {
        let currency = currency.into().to_ascii_uppercase();
        let minor_digits = currency_minor_digits(&currency);
        let signed = if is_refund && minor_units > 0 {
            -minor_units
        } else {
            minor_units
        };
        let raw = format_minor_units(&currency, signed, minor_digits);
        Self {
            currency,
            minor_units: signed,
            minor_digits,
            raw,
            is_refund: is_refund || signed < 0,
        }
    }

    /// Signed minor units (negative when `is_refund` is set).
    pub fn signed_minor_units(&self) -> i64 {
        if self.is_refund && self.minor_units > 0 {
            -self.minor_units
        } else {
            self.minor_units
        }
    }

    /// Human-readable formatted amount (e.g. `"$42.18"`, `"-$15.00"`, `"¥12,800"`).
    pub fn format_display(&self) -> String {
        format_minor_units(&self.currency, self.signed_minor_units(), self.minor_digits)
    }

    /// Plain decimal representation for CSV export (no currency symbol or thousands separators,
    /// e.g. `"42.18"`, `"-15.00"`, `"12800"`).
    pub fn format_decimal_plain(&self) -> String {
        let signed = self.signed_minor_units();
        let neg = signed < 0;
        let abs = signed.unsigned_abs();
        let scale = pow10_i64(self.minor_digits) as u64;
        let whole = abs / scale;
        let frac = abs % scale;
        let sign = if neg { "-" } else { "" };
        if self.minor_digits == 0 {
            format!("{sign}{whole}")
        } else {
            let width = usize::from(self.minor_digits);
            format!("{sign}{whole}.{frac:0width$}")
        }
    }
}

/// Currency tokens ordered longest-first so multi-character prefixes (`CA$`, `US$`, `EUR`) match
/// ahead of single-character symbols (`$`).
const PREFIX_CURRENCIES: &[(&str, &str)] = &[
    ("US$", "USD"),
    ("CA$", "CAD"),
    ("AU$", "AUD"),
    ("NZ$", "NZD"),
    ("HK$", "HKD"),
    ("SG$", "SGD"),
    ("MX$", "MXN"),
    ("JP¥", "JPY"),
    ("CN¥", "CNY"),
    ("RMB", "CNY"),
    ("USD", "USD"),
    ("EUR", "EUR"),
    ("GBP", "GBP"),
    ("JPY", "JPY"),
    ("CAD", "CAD"),
    ("AUD", "AUD"),
    ("NZD", "NZD"),
    ("CHF", "CHF"),
    ("SEK", "SEK"),
    ("NOK", "NOK"),
    ("DKK", "DKK"),
    ("INR", "INR"),
    ("KRW", "KRW"),
    ("CNY", "CNY"),
    ("HKD", "HKD"),
    ("SGD", "SGD"),
    ("MXN", "MXN"),
    ("BRL", "BRL"),
    ("PLN", "PLN"),
    ("CZK", "CZK"),
    ("ZAR", "ZAR"),
    ("ILS", "ILS"),
    ("AED", "AED"),
    ("SAR", "SAR"),
    ("THB", "THB"),
    ("MYR", "MYR"),
    ("PHP", "PHP"),
    ("TWD", "TWD"),
    ("KWD", "KWD"),
    ("BHD", "BHD"),
    ("OMR", "OMR"),
    ("JOD", "JOD"),
    ("VND", "VND"),
    ("CLP", "CLP"),
    ("ISK", "ISK"),
    ("C$", "CAD"),
    ("A$", "AUD"),
    ("S$", "SGD"),
    ("R$", "BRL"),
    ("Rs.", "INR"),
    ("Fr.", "CHF"),
    ("$", "USD"),
    ("€", "EUR"),
    ("£", "GBP"),
    ("¥", "JPY"),
    ("₩", "KRW"),
    ("₹", "INR"),
];

const SUFFIX_CURRENCIES: &[(&str, &str)] = &[
    ("USD", "USD"),
    ("EUR", "EUR"),
    ("GBP", "GBP"),
    ("JPY", "JPY"),
    ("CAD", "CAD"),
    ("AUD", "AUD"),
    ("NZD", "NZD"),
    ("CHF", "CHF"),
    ("SEK", "SEK"),
    ("NOK", "NOK"),
    ("DKK", "DKK"),
    ("INR", "INR"),
    ("KRW", "KRW"),
    ("CNY", "CNY"),
    ("RMB", "CNY"),
    ("HKD", "HKD"),
    ("SGD", "SGD"),
    ("MXN", "MXN"),
    ("BRL", "BRL"),
    ("PLN", "PLN"),
    ("CZK", "CZK"),
    ("ZAR", "ZAR"),
    ("ILS", "ILS"),
    ("AED", "AED"),
    ("SAR", "SAR"),
    ("THB", "THB"),
    ("MYR", "MYR"),
    ("PHP", "PHP"),
    ("TWD", "TWD"),
    ("KWD", "KWD"),
    ("BHD", "BHD"),
    ("OMR", "OMR"),
    ("JOD", "JOD"),
    ("VND", "VND"),
    ("CLP", "CLP"),
    ("ISK", "ISK"),
    ("€", "EUR"),
    ("£", "GBP"),
    ("¥", "JPY"),
    ("₩", "KRW"),
    ("₹", "INR"),
    ("$", "USD"),
];

fn starts_with_token_ci(s: &str, token: &str) -> Option<usize> {
    if s.len() < token.len() || !s.is_char_boundary(token.len()) {
        return None;
    }
    let head = &s[..token.len()];
    if !head.eq_ignore_ascii_case(token) {
        return None;
    }
    // Alpha ISO tokens must not merge into a following ASCII letter (e.g. "CADet" or "USDollar").
    let ends_alpha = token.bytes().last().is_some_and(|b| b.is_ascii_alphabetic());
    if ends_alpha
        && let Some(next_ch) = s[token.len()..].chars().next()
        && next_ch.is_ascii_alphabetic()
    {
        return None;
    }
    Some(token.len())
}

fn ends_with_token_ci(s: &str, token: &str) -> Option<usize> {
    if s.len() < token.len() {
        return None;
    }
    let start = s.len() - token.len();
    if !s.is_char_boundary(start) {
        return None;
    }
    let tail = &s[start..];
    if !tail.eq_ignore_ascii_case(token) {
        return None;
    }
    // Alpha suffix tokens must be separated from a preceding letter (digits or whitespace are ok).
    let starts_alpha = token.bytes().next().is_some_and(|b| b.is_ascii_alphabetic());
    if starts_alpha
        && let Some(prev_ch) = s[..start].chars().next_back()
        && prev_ch.is_ascii_alphabetic()
    {
        return None;
    }
    Some(start)
}

fn match_prefix_currency(s: &str) -> Option<(&'static str, usize)> {
    for &(token, code) in PREFIX_CURRENCIES {
        if let Some(len) = starts_with_token_ci(s, token) {
            return Some((code, len));
        }
    }
    None
}

fn match_suffix_currency(s: &str) -> Option<(&'static str, usize)> {
    for &(token, code) in SUFFIX_CURRENCIES {
        if let Some(start) = ends_with_token_ci(s, token) {
            return Some((code, start));
        }
    }
    None
}

fn strip_leading_sign(s: &str) -> (&str, bool) {
    let trimmed = s.trim_start();
    if let Some(rest) = trimmed.strip_prefix('-') {
        (rest.trim_start(), true)
    } else if let Some(rest) = trimmed.strip_prefix('\u{2212}') {
        (rest.trim_start(), true)
    } else if let Some(rest) = trimmed.strip_prefix('+') {
        (rest.trim_start(), false)
    } else {
        (trimmed, false)
    }
}

/// Returns `true` for currencies where a single `.` followed by 3 digits (`€1.200`) commonly
/// denotes a thousands separator rather than 3 fractional decimal places.
fn uses_dot_thousands(currency: &str) -> bool {
    matches!(
        currency,
        "EUR" | "BRL" | "DKK" | "NOK" | "SEK" | "PLN" | "CZK" | "CLP" | "VND" | "ISK"
    )
}

/// Parses a standalone numeric fragment (`"1,234.56"`, `"1.234,56"`, `"12,50"`, `"12,800"`,
/// `"1'250.00"`, `"1 250,00"`) into unsigned minor units for `minor_digits`.
fn parse_number_minor_units(raw: &str, minor_digits: u8, allow_dot_thousands: bool) -> Option<i64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    // Must start and end with an ASCII digit.
    if !s.bytes().next().is_some_and(|b| b.is_ascii_digit())
        || !s.bytes().last().is_some_and(|b| b.is_ascii_digit())
    {
        return None;
    }

    // Normalize apostrophe and space/NBSP thousands separators out after verifying digits-only around them.
    let mut cleaned = String::with_capacity(s.len());
    let chars: Vec<char> = s.chars().collect();
    for (idx, &ch) in chars.iter().enumerate() {
        if ch.is_ascii_digit() || ch == '.' || ch == ',' {
            cleaned.push(ch);
        } else if ch == '\'' || ch == ' ' || ch == '\u{00A0}' {
            // Thousands separator must sit directly between digits.
            let prev_digit = idx > 0 && chars[idx - 1].is_ascii_digit();
            let next_digit = idx + 1 < chars.len() && chars[idx + 1].is_ascii_digit();
            if !prev_digit || !next_digit {
                return None;
            }
        } else {
            return None;
        }
    }

    let dot_count = cleaned.bytes().filter(|&b| b == b'.').count();
    let comma_count = cleaned.bytes().filter(|&b| b == b',').count();

    let (whole_str, frac_str): (String, &str) = match (dot_count, comma_count) {
        (0, 0) => (cleaned.clone(), ""),
        (d, c) if d > 0 && c > 0 => {
            // Whichever separator appears last is the decimal separator.
            let last_dot = cleaned.rfind('.')?;
            let last_comma = cleaned.rfind(',')?;
            let (dec_pos, thou_char) = if last_dot > last_comma {
                (last_dot, ',')
            } else {
                (last_comma, '.')
            };
            let int_part = &cleaned[..dec_pos];
            let frac_part = &cleaned[dec_pos + 1..];
            // Decimal separator must not also appear in int_part.
            let dec_char = if thou_char == ',' { '.' } else { ',' };
            if int_part.contains(dec_char) || frac_part.is_empty() || !frac_part.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            if !valid_thousands_groups(int_part, thou_char) {
                return None;
            }
            (int_part.replace(thou_char, ""), frac_part)
        }
        (1, 0) => {
            let pos = cleaned.find('.')?;
            let int_part = &cleaned[..pos];
            let frac_part = &cleaned[pos + 1..];
            if frac_part.is_empty() {
                return None;
            }
            if minor_digits == 0 && frac_part.len() == 3 && !int_part.is_empty() && int_part.len() <= 3 {
                // e.g. "¥1.200"
                (format!("{int_part}{frac_part}"), "")
            } else if frac_part.len() <= usize::from(minor_digits) {
                (int_part.to_owned(), frac_part)
            } else if allow_dot_thousands && frac_part.len() == 3 && !int_part.is_empty() && int_part.len() <= 3 {
                // European thousands separator without decimals, e.g. "€1.200"
                (format!("{int_part}{frac_part}"), "")
            } else {
                return None;
            }
        }
        (d, 0) if d > 1 => {
            if !valid_thousands_groups(&cleaned, '.') {
                return None;
            }
            (cleaned.replace('.', ""), "")
        }
        (0, 1) => {
            let pos = cleaned.find(',')?;
            let int_part = &cleaned[..pos];
            let frac_part = &cleaned[pos + 1..];
            if frac_part.is_empty() {
                return None;
            }
            if frac_part.len() == 3 && !int_part.is_empty() && int_part.len() <= 3 {
                // Standard thousands separator (e.g. "$1,200" or "¥12,800")
                (format!("{int_part}{frac_part}"), "")
            } else if minor_digits > 0 && frac_part.len() <= usize::from(minor_digits) {
                // European decimal comma (e.g. "€12,50" or "€49,9")
                (int_part.to_owned(), frac_part)
            } else {
                return None;
            }
        }
        (0, c) if c > 1 => {
            if !valid_thousands_groups(&cleaned, ',') {
                return None;
            }
            (cleaned.replace(',', ""), "")
        }
        _ => return None,
    };

    if whole_str.is_empty() || !whole_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }

    let whole: i64 = whole_str.parse().ok()?;
    let scale = pow10_i64(minor_digits);

    let frac_val: i64 = if minor_digits == 0 {
        if !frac_str.is_empty() && frac_str.bytes().any(|b| b != b'0') {
            // Non-zero fractional digits on a zero-decimal currency: reject malformed input.
            return None;
        }
        0
    } else if frac_str.is_empty() {
        0
    } else {
        let md = usize::from(minor_digits);
        if frac_str.len() > md {
            // Allow trailing zeros beyond minor_digits (e.g. "$12.500"), otherwise reject.
            if frac_str[md..].bytes().any(|b| b != b'0') {
                return None;
            }
            frac_str[..md].parse().ok()?
        } else {
            let parsed: i64 = frac_str.parse().ok()?;
            let pad = u8::try_from(md - frac_str.len()).ok()?;
            parsed.checked_mul(pow10_i64(pad))?
        }
    };

    let minor = whole.checked_mul(scale)?.checked_add(frac_val)?;
    if minor > MAX_AMOUNT_MINOR_UNITS {
        return None;
    }
    Some(minor)
}

fn valid_thousands_groups(int_part: &str, sep: char) -> bool {
    let groups: Vec<&str> = int_part.split(sep).collect();
    if groups.len() < 2 {
        return false;
    }
    let first = groups[0];
    if first.is_empty() || first.len() > 3 || !first.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    // Support standard 3-digit grouping (`1,234,567`) as well as Indian grouping (`1,23,456`).
    let last_idx = groups.len() - 1;
    let standard = groups[1..]
        .iter()
        .all(|g| g.len() == 3 && g.bytes().all(|b| b.is_ascii_digit()));
    if standard {
        return true;
    }
    groups[last_idx].len() == 3
        && groups[last_idx].bytes().all(|b| b.is_ascii_digit())
        && groups[1..last_idx]
            .iter()
            .all(|g| g.len() == 2 && g.bytes().all(|b| b.is_ascii_digit()))
}

/// Parses a single monetary string (e.g. `"$42.18"`, `"€1.234,50"`, `"12,800 JPY"`, `"$49.99 CAD"`,
/// `"-$15.00"`, `"($42.18)"`) into an exact [`MoneyAmount`].
pub fn parse_amount(input: &str) -> Option<MoneyAmount> {
    let raw_trimmed = input.trim();
    if raw_trimmed.is_empty() {
        return None;
    }

    // Detect accounting parentheses `($42.18)`.
    let (inner, paren_neg) = if raw_trimmed.starts_with('(') && raw_trimmed.ends_with(')') {
        (raw_trimmed[1..raw_trimmed.len() - 1].trim(), true)
    } else {
        (raw_trimmed, false)
    };

    let (mut rest, leading_neg) = strip_leading_sign(inner);
    let mut neg = paren_neg || leading_neg;

    let mut prefix_code: Option<&'static str> = None;
    if let Some((code, len)) = match_prefix_currency(rest) {
        prefix_code = Some(code);
        rest = rest[len..].trim_start();
        // Handle `$-42.18` or `USD -42.18`.
        let (after_sign, inner_neg) = strip_leading_sign(rest);
        if inner_neg {
            neg = true;
            rest = after_sign;
        }
    }

    let mut suffix_code: Option<&'static str> = None;
    let trimmed_end = rest.trim_end();
    if let Some((code, start)) = match_suffix_currency(trimmed_end) {
        suffix_code = Some(code);
        rest = trimmed_end[..start].trim_end();
    }

    // Refine ambiguous `$` prefix when an explicit trailing ISO code exists (e.g. `"$42.50 CAD"`).
    let currency = match (prefix_code, suffix_code) {
        (Some("USD"), Some(explicit)) if explicit != "USD" => explicit,
        (Some("JPY"), Some("CNY")) => "CNY",
        (Some(p), Some(s)) if p == s => p,
        (Some(p), None) => p,
        (None, Some(s)) => s,
        (Some(p), Some(_)) => p,
        (None, None) => return None,
    };

    let minor_digits = currency_minor_digits(currency);
    let unsigned_minor =
        parse_number_minor_units(rest, minor_digits, uses_dot_thousands(currency))?;
    let signed_minor = if neg {
        -unsigned_minor
    } else {
        unsigned_minor
    };

    Some(MoneyAmount {
        currency: currency.to_owned(),
        minor_units: signed_minor,
        minor_digits,
        raw: raw_trimmed.to_owned(),
        is_refund: neg,
    })
}

/// Anchors that strongly signal the authoritative amount in a receipt/invoice/refund line.
const HIGH_PRIORITY_ANCHORS: &[&str] = &[
    "grand total",
    "order total",
    "invoice total",
    "total charged",
    "total paid",
    "total due",
    "amount charged",
    "amount paid",
    "amount due",
    "balance due",
    "payment of",
    "refund of",
    "refunded",
    "charged",
    "paid",
    "total",
];

/// Promo/marketing phrases immediately before a currency amount that indicate a non-receipt price.
const PROMO_PREFIXES: &[&str] = &[
    "save ",
    "up to ",
    "over ",
    "orders over ",
    "spend ",
    "earn ",
    "get ",
    "win ",
    "bonus ",
    "off orders ",
    "under ",
    "starting at ",
    "as low as ",
];

/// Promo/marketing phrases immediately after a currency amount.
const PROMO_SUFFIXES: &[&str] = &[" off", " cash back", " cashback", " credit toward", " back"];

#[derive(Clone, Debug)]
struct AmountCandidate {
    amount: MoneyAmount,
    score: i32,
    position: usize,
}

/// Scans free-form text (subject, triage summary, preview) and picks the most authoritative
/// monetary amount, preferring explicit totals/charges/dues/refunds and ignoring promo offers.
pub fn extract_amount_from_text(text: &str) -> Option<MoneyAmount> {
    if text.trim().is_empty() {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    let mut best: Option<AmountCandidate> = None;

    for (start, end) in scan_amount_spans(text) {
        let slice = text[start..end].trim();
        let Some(mut amount) = parse_amount(slice) else {
            continue;
        };

        // Check surrounding context for promo exclusions and total anchors.
        let before_start = floor_char_boundary(&lower, start.saturating_sub(36));
        let before = &lower[before_start..start];
        let after_end = ceil_char_boundary(&lower, (end + 24).min(lower.len()));
        let after = &lower[end..after_end];

        if is_promo_context(before, after) {
            continue;
        }

        let mut score: i32 = 10;
        if let Some(anchor_bonus) = anchor_score(before) {
            score += anchor_bonus;
        }
        if contains_word(before, "subtotal") || contains_word(before, "tax") || contains_word(before, "shipping") {
            score -= 20;
        }
        if contains_word(before, "refund")
            || contains_word(before, "refunded")
            || contains_word(before, "credited")
            || contains_word(before, "credit memo")
        {
            amount.is_refund = true;
            if amount.minor_units > 0 {
                amount.minor_units = -amount.minor_units;
            }
            score += 35;
        }
        // Slightly prefer decimal-formatted amounts over bare integers (`$42.18` over `$20`).
        if slice.contains('.') || slice.contains(',') {
            score += 5;
        }

        let replace = match &best {
            None => true,
            Some(prev) => score > prev.score || (score == prev.score && start > prev.position),
        };
        if replace {
            best = Some(AmountCandidate {
                amount,
                score,
                position: start,
            });
        }
    }

    best.map(|c| c.amount)
}

fn is_promo_context(before: &str, after: &str) -> bool {
    let before_trim = before.trim_end_matches([':', '-', ' ']);
    if PROMO_PREFIXES
        .iter()
        .any(|p| before.ends_with(p) || before_trim.ends_with(p.trim_end()))
    {
        return true;
    }
    PROMO_SUFFIXES.iter().any(|s| after.starts_with(s))
}

fn anchor_score(before: &str) -> Option<i32> {
    let mut best: Option<i32> = None;
    for (idx, &anchor) in HIGH_PRIORITY_ANCHORS.iter().enumerate() {
        if let Some(pos) = before.rfind(anchor) {
            // Closer anchor wins; earlier entries in HIGH_PRIORITY_ANCHORS have higher weight.
            let dist = before.len().saturating_sub(pos + anchor.len());
            if dist <= 18 {
                let weight = 80 - i32::try_from(idx * 3).unwrap_or(0) - i32::try_from(dist).unwrap_or(0);
                best = Some(best.map_or(weight, |b| b.max(weight)));
            }
        }
    }
    best
}

/// Finds candidate byte ranges in `text` that look like currency + number or number + currency.
pub(crate) fn scan_amount_spans(text: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;

    while i < text.len() {
        if !text.is_char_boundary(i) {
            i += 1;
            continue;
        }

        // Case 1: Optional sign / '(' followed by prefix currency symbol/code + number (+ optional trailing code).
        let span_start = i;
        let mut cursor = i;
        let mut has_open_paren = false;
        if text[cursor..].starts_with('(') {
            has_open_paren = true;
            cursor += 1;
        } else if text[cursor..].starts_with('-') || text[cursor..].starts_with('+') {
            // Only treat '-' / '+' as sign if preceded by start or non-alphanumeric (avoid "Order-100").
            let prev_ok = i == 0
                || text[..i]
                    .chars()
                    .next_back()
                    .is_none_or(|c| !c.is_ascii_alphanumeric());
            if prev_ok {
                cursor += 1;
            }
        } else if text[cursor..].starts_with('\u{2212}') {
            cursor += '\u{2212}'.len_utf8();
        }

        let prev_boundary_ok = cursor == 0
            || text[..cursor]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_ascii_alphanumeric());

        if prev_boundary_ok && let Some((_code, tok_len)) = match_prefix_currency(&text[cursor..]) {
            let after_tok = cursor + tok_len;
            let mut num_start = after_tok;
            // Allow at most 1 space/NBSP between currency and number (`USD 42.18`, `CHF 85.00`).
            if text[num_start..].starts_with(' ') {
                num_start += 1;
            } else if text[num_start..].starts_with('\u{00A0}') {
                num_start += '\u{00A0}'.len_utf8();
            }
            // Allow `$-42.18`.
            if text[num_start..].starts_with('-') {
                num_start += 1;
            } else if text[num_start..].starts_with('\u{2212}') {
                num_start += '\u{2212}'.len_utf8();
            }

            if let Some(num_end) = scan_number_end(text, num_start) {
                let mut end = num_end;
                // Check for optional trailing explicit ISO currency (e.g. "$42.50 CAD").
                if let Some(trail_end) = scan_trailing_currency_end(text, num_end) {
                    end = trail_end;
                }
                if has_open_paren && text[end..].starts_with(')') {
                    end += 1;
                }
                // Ensure number isn't embedded in an alphanumeric identifier (e.g. "$50k" or "$12abc").
                let next_ok = end >= text.len()
                    || text[end..]
                        .chars()
                        .next()
                        .is_none_or(|c| !c.is_ascii_alphanumeric());
                if next_ok {
                    spans.push((span_start, end));
                    i = end;
                    continue;
                }
            }
        }

        // Case 2: Number followed by suffix currency (`"42.18 USD"`, `"49,99 €"`, `"12,800 JPY"`).
        let at_digit = bytes.get(i).is_some_and(u8::is_ascii_digit);
        let before_digit_ok = i == 0
            || text[..i]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '.' && c != ',' && c != '#');
        if at_digit
            && before_digit_ok
            && let Some(num_end) = scan_number_end(text, i)
            && let Some(end) = scan_trailing_currency_end(text, num_end)
        {
            let mut start = i;
            if start > 0 && bytes[start - 1] == b'-' {
                let before_minus_ok = start == 1
                    || text[..start - 1]
                        .chars()
                        .next_back()
                        .is_none_or(|c| !c.is_ascii_alphanumeric());
                if before_minus_ok {
                    start -= 1;
                }
            }
            spans.push((start, end));
            i = end;
            continue;
        }

        let ch_len = text[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }

    spans
}

fn scan_number_end(text: &str, start: usize) -> Option<usize> {
    if start >= text.len() || !text.as_bytes()[start].is_ascii_digit() {
        return None;
    }
    let mut end = start;
    let mut seen_sep = false;
    while end < text.len() {
        let rest = &text[end..];
        let Some(ch) = rest.chars().next() else {
            break;
        };
        if ch.is_ascii_digit() {
            end += 1;
        } else if matches!(ch, '.' | ',' | '\'') {
            // Consume separator only if followed by a digit.
            let next_pos = end + ch.len_utf8();
            if text.as_bytes().get(next_pos).is_some_and(u8::is_ascii_digit) {
                seen_sep = true;
                end = next_pos;
            } else {
                break;
            }
        } else if (ch == ' ' || ch == '\u{00A0}') && !seen_sep {
            // Space thousands separator ONLY when followed by one or more 3-digit groups that end
            // directly in a 2-digit decimal (`.dd` / `,dd`) or a trailing currency token — never
            // merging "$15 100% paid", "$12 345 Main St", or "$20 500 points".
            let mut probe = end;
            let mut groups = 0usize;
            while probe < text.len() {
                let Some(sp) = text[probe..].chars().next().filter(|&c| c == ' ' || c == '\u{00A0}') else {
                    break;
                };
                let after_sp = probe + sp.len_utf8();
                let digit_run = text[after_sp..].bytes().take_while(u8::is_ascii_digit).count();
                if digit_run != 3 {
                    break;
                }
                probe = after_sp + 3;
                groups += 1;
            }
            if groups > 0 {
                let tail = &text[probe..];
                let has_two_decimals = (tail.starts_with('.') || tail.starts_with(','))
                    && tail.len() >= 3
                    && tail.as_bytes()[1].is_ascii_digit()
                    && tail.as_bytes()[2].is_ascii_digit()
                    && tail
                        .get(3..)
                        .and_then(|s| s.chars().next())
                        .is_none_or(|c| !c.is_ascii_alphanumeric());
                let has_trailing_currency = scan_trailing_currency_end(text, probe).is_some();
                if has_two_decimals || has_trailing_currency {
                    end = probe;
                    continue;
                }
            }
            break;
        } else {
            break;
        }
    }
    if end > start { Some(end) } else { None }
}

fn scan_trailing_currency_end(text: &str, num_end: usize) -> Option<usize> {
    let mut pos = num_end;
    if text[pos..].starts_with(' ') {
        pos += 1;
    } else if text[pos..].starts_with('\u{00A0}') {
        pos += '\u{00A0}'.len_utf8();
    }
    for &(token, _code) in SUFFIX_CURRENCIES {
        // Avoid matching trailing bare `$` with a space (`"100 $"` is usually the start of next price).
        if token == "$" && pos > num_end {
            continue;
        }
        if let Some(len) = starts_with_token_ci(&text[pos..], token) {
            let end = pos + len;
            let next_ok = end >= text.len()
                || text[end..]
                    .chars()
                    .next()
                    .is_none_or(|c| !c.is_ascii_alphanumeric());
            if next_ok {
                return Some(end);
            }
        }
    }
    None
}

/// Aggregated spend/refund rollup for one single ISO-4217 currency.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CurrencyTotal {
    pub currency: String,
    pub minor_digits: u8,
    /// Sum of positive (non-refund) amounts in minor units.
    pub spend_minor_units: i64,
    /// Positive magnitude of refunded/credited amounts in minor units.
    pub refund_minor_units: i64,
    /// Net total (`spend_minor_units - refund_minor_units`) in minor units.
    pub net_minor_units: i64,
    /// Total number of records carrying an amount in this currency.
    pub count: usize,
    /// Number of refund/credit records in this currency.
    pub refund_count: usize,
}

impl CurrencyTotal {
    /// Formatted net total (e.g. `"$1,248.40"`).
    pub fn format_net(&self) -> String {
        format_minor_units(&self.currency, self.net_minor_units, self.minor_digits)
    }

    /// Formatted gross spend excluding refunds.
    pub fn format_spend(&self) -> String {
        format_minor_units(&self.currency, self.spend_minor_units, self.minor_digits)
    }

    /// Formatted refund total (positive magnitude).
    pub fn format_refund(&self) -> String {
        format_minor_units(&self.currency, self.refund_minor_units, self.minor_digits)
    }
}

/// Groups monetary amounts by currency without mixing distinct currencies.
/// Sorted by record count descending, then absolute net magnitude descending, then ISO code ascending.
pub fn rollup_currencies<'a>(
    amounts: impl IntoIterator<Item = &'a MoneyAmount>,
) -> Vec<CurrencyTotal> {
    let mut by_code: BTreeMap<String, CurrencyTotal> = BTreeMap::new();
    for amount in amounts {
        let entry = by_code
            .entry(amount.currency.clone())
            .or_insert_with(|| CurrencyTotal {
                currency: amount.currency.clone(),
                minor_digits: amount.minor_digits,
                spend_minor_units: 0,
                refund_minor_units: 0,
                net_minor_units: 0,
                count: 0,
                refund_count: 0,
            });
        let signed = amount.signed_minor_units();
        entry.count += 1;
        if amount.is_refund || signed < 0 {
            let mag = signed.saturating_abs();
            entry.refund_minor_units = entry.refund_minor_units.saturating_add(mag);
            entry.refund_count += 1;
        } else {
            entry.spend_minor_units = entry.spend_minor_units.saturating_add(signed);
        }
        entry.net_minor_units = entry
            .spend_minor_units
            .saturating_sub(entry.refund_minor_units);
    }

    let mut totals: Vec<CurrencyTotal> = by_code.into_values().collect();
    totals.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| {
                b.net_minor_units
                    .unsigned_abs()
                    .cmp(&a.net_minor_units.unsigned_abs())
            })
            .then_with(|| a.currency.cmp(&b.currency))
    });
    totals
}

/// Formats a multi-currency rollup as `"$1,248.40 · €189.00"`, or `"—"` when empty.
pub fn format_currency_rollup(totals: &[CurrencyTotal]) -> String {
    if totals.is_empty() {
        return "—".to_owned();
    }
    totals
        .iter()
        .map(CurrencyTotal::format_net)
        .collect::<Vec<_>>()
        .join(" · ")
}

/// The same in `room` points: as many whole amounts as fit, then how many more there are. An amount is
/// never cut: "£46" of "£46.30" would be wrong. (`wide`: how wide words are.)
fn currency_rollup_in(totals: &[CurrencyTotal], room: f32, wide: impl Fn(&str) -> f32) -> String {
    let all = format_currency_rollup(totals);
    if wide(&all) <= room {
        return all;
    }
    (1..totals.len())
        .rev()
        .map(|n| format!("{} + {} more", format_currency_rollup(&totals[..n]), totals.len() - n))
        .find(|words| wide(words) <= room)
        .unwrap_or_default()
}

// -----------------------------------------------------------------------------
// Merchant Normalization & Extraction
// -----------------------------------------------------------------------------

const MERCHANT_FACT_LABELS: &[&str] = &[
    "merchant",
    "vendor",
    "store",
    "seller",
    "biller",
    "airline",
    "hotel",
    "provider",
    "company",
];

const MERCHANT_VIA_SUFFIXES: &[&str] = &[
    " via stripe",
    " via square",
    " via paypal",
    " via shopify",
    " via paddle",
    " via fastspring",
    " via gumroad",
    " via bill.com",
    " via intuit",
    " via quickbooks",
];

const MERCHANT_ROLE_SUFFIXES: &[&str] = &[
    " billing",
    " receipts",
    " receipt",
    " invoices",
    " invoice",
    " orders",
    " payments",
    " support",
    " notifications",
    " no-reply",
    " noreply",
];

/// Produces a stable lowercase key for grouping records from the same merchant across sender
/// variations (`"Stripe Billing"`, `"Stripe, Inc."`, `"stripe.com"`).
pub fn normalize_merchant_key(name: &str) -> String {
    let mut cleaned = strip_merchant_noise(name).to_ascii_lowercase();
    for suffix in [" inc.", " inc", " llc", " ltd.", " ltd", " corp.", " corp", " co.", " pbc"] {
        if let Some(base) = cleaned.strip_suffix(suffix) {
            let trimmed = base.trim_end_matches([',', ' ']);
            if !trimmed.is_empty() {
                cleaned = trimmed.to_owned();
                break;
            }
        }
    }
    let mut out = String::with_capacity(cleaned.len());
    let mut prev_space = false;
    for ch in cleaned.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            prev_space = false;
        } else if !prev_space && !out.is_empty() {
            out.push(' ');
            prev_space = true;
        }
    }
    out.trim().to_owned()
}

fn strip_merchant_noise(raw: &str) -> String {
    let mut name = raw.trim().trim_matches('"').trim_matches('\'').trim().to_owned();
    let lower = name.to_ascii_lowercase();
    for via in MERCHANT_VIA_SUFFIXES {
        if let Some(idx) = lower.find(via) {
            let head = name[..idx].trim();
            if !head.is_empty() {
                name = head.to_owned();
                break;
            }
        }
    }
    let lower2 = name.to_ascii_lowercase();
    for role in MERCHANT_ROLE_SUFFIXES {
        if lower2.ends_with(role) {
            let head = name[..name.len() - role.len()].trim();
            if head.len() >= 2 {
                name = head.to_owned();
                break;
            }
        }
    }
    name
}

fn merchant_from_domain(address: &str) -> Option<String> {
    let addr = address
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>');
    let domain = addr.rsplit_once('@')?.1.trim();
    if domain.is_empty() {
        return None;
    }
    let reg = glance::registrable(domain);
    let stem = reg.split('.').next().unwrap_or(&reg).trim();
    if stem.is_empty() {
        return None;
    }
    Some(title_case_token(stem))
}

fn title_case_token(token: &str) -> String {
    let mut out = String::with_capacity(token.len());
    for (idx, part) in token.split(['-', '_']).enumerate() {
        if part.is_empty() {
            continue;
        }
        if idx > 0 {
            out.push(' ');
        }
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.push(first.to_ascii_uppercase());
            out.extend(chars);
        }
    }
    out
}

/// Extracts `(display_name, merchant_key)` for a receipt/record thread.
pub fn extract_merchant(
    summary: &Summary,
    triage_detail: Option<&ThreadTriage>,
) -> (String, String) {
    // 1. Structured Wave A summary fact when full triage is available.
    if let Some(facts) = triage_detail.and_then(|t| t.summary.as_ref()).map(|s| &s.facts)
        && let Some(fact) = find_fact(facts, MERCHANT_FACT_LABELS)
    {
        let display = strip_merchant_noise(&fact.value);
        if !display.is_empty() {
            let key = normalize_merchant_key(&display);
            if !key.is_empty() {
                return (display, key);
            }
        }
    }

    // 2. Clean sender display name (when not a raw email address).
    let sender = summary.facts.sender.trim();
    if !sender.is_empty() && !sender.contains('@') {
        let display = strip_merchant_noise(sender);
        if !display.is_empty() {
            let key = normalize_merchant_key(&display);
            if !key.is_empty() {
                return (display, key);
            }
        }
    }

    // 3. Registrable domain fallback from sender_address or participant list.
    let addr = summary
        .facts
        .sender_address
        .as_deref()
        .or_else(|| {
            summary
                .people
                .iter()
                .find(|p| p.sender)
                .and_then(|p| p.address.as_deref())
        })
        .or_else(|| if sender.contains('@') { Some(sender) } else { None });

    if let Some(addr) = addr
        && let Some(display) = merchant_from_domain(addr)
    {
        let key = normalize_merchant_key(&display);
        return (display, key);
    }

    let fallback = if !sender.is_empty() {
        sender.to_owned()
    } else {
        "Unknown merchant".to_owned()
    };
    let key = normalize_merchant_key(&fallback);
    (fallback, key)
}

// -----------------------------------------------------------------------------
// Order / Invoice / Confirmation Reference Extraction
// -----------------------------------------------------------------------------

const ORDER_FACT_PATTERNS: &[(&str, &str)] = &[
    ("order", "Order"),
    ("invoice", "Invoice"),
    ("confirmation", "Confirmation"),
    ("booking", "Booking"),
    ("reservation", "Booking"),
    ("itinerary", "Confirmation"),
    ("locator", "Confirmation"),
    ("pnr", "Confirmation"),
    ("tracking", "Tracking"),
    ("receipt #", "Receipt"),
    ("receipt number", "Receipt"),
    ("reference", "Reference"),
    ("ref", "Reference"),
];

const REFERENCE_STOPWORDS: &[&str] = &[
    "confirmed",
    "confirmation",
    "received",
    "summary",
    "details",
    "detail",
    "status",
    "complete",
    "completed",
    "number",
    "total",
    "your",
    "from",
    "date",
    "paid",
    "receipt",
    "invoice",
    "order",
    "booking",
    "reference",
    "ready",
    "available",
    "updated",
    "shipped",
    "delivered",
    "canceled",
    "cancelled",
    "pending",
    "attached",
    "below",
    "here",
    "today",
    "statement",
    "payment",
    "billing",
    "refund",
    "account",
    "email",
    "thank",
    "thanks",
];

const REFERENCE_PHRASES: &[(&str, &str, bool)] = &[
    // (lowercase prefix phrase, display label, allow_letters_only_pnr)
    ("order number", "Order", false),
    ("order no.", "Order", false),
    ("order no", "Order", false),
    ("order id", "Order", false),
    ("order #", "Order", false),
    ("order:", "Order", false),
    ("order ", "Order", false),
    ("invoice number", "Invoice", false),
    ("invoice no.", "Invoice", false),
    ("invoice no", "Invoice", false),
    ("invoice id", "Invoice", false),
    ("invoice #", "Invoice", false),
    ("invoice:", "Invoice", false),
    ("invoice ", "Invoice", false),
    ("bill #", "Invoice", false),
    ("confirmation number", "Confirmation", true),
    ("confirmation code", "Confirmation", true),
    ("confirmation #", "Confirmation", true),
    ("confirmation:", "Confirmation", true),
    ("booking reference", "Booking", true),
    ("booking ref", "Booking", true),
    ("booking code", "Booking", true),
    ("booking #", "Booking", true),
    ("booking:", "Booking", true),
    ("reservation #", "Booking", true),
    ("reservation number", "Booking", true),
    ("reservation:", "Booking", true),
    ("record locator", "Confirmation", true),
    ("itinerary #", "Confirmation", true),
    ("itinerary:", "Confirmation", true),
    ("pnr:", "Confirmation", true),
    ("pnr ", "Confirmation", true),
    ("receipt #", "Receipt", false),
    ("receipt number", "Receipt", false),
    ("receipt no.", "Receipt", false),
    ("reference #", "Reference", false),
    ("reference number", "Reference", false),
    ("reference:", "Reference", false),
    ("ref #", "Reference", false),
    ("ref:", "Reference", false),
    ("tracking #", "Tracking", false),
    ("tracking number", "Tracking", false),
];

fn clean_reference_token(raw: &str, allow_letters_only: bool) -> Option<String> {
    let token = raw
        .trim()
        .trim_start_matches(['#', ':', '(', '[', '"', '\''])
        .trim_end_matches(['.', ',', ';', ':', ')', ']', '!', '?', '"', '\'']);

    if token.len() < 3 || token.len() > 32 {
        return None;
    }
    if !token.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
        || !token.bytes().last().is_some_and(|b| b.is_ascii_alphanumeric())
    {
        return None;
    }
    if !token
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'/'))
    {
        return None;
    }

    let lower = token.to_ascii_lowercase();
    if REFERENCE_STOPWORDS.contains(&lower.as_str()) {
        return None;
    }

    let has_digit = token.bytes().any(|b| b.is_ascii_digit());
    if has_digit {
        // Reject bare 4-digit calendar years (e.g. "2026") unless accompanied by letters/dashes.
        if token.len() == 4
            && token.bytes().all(|b| b.is_ascii_digit())
            && (token.starts_with("19") || token.starts_with("20"))
        {
            return None;
        }
        return Some(token.to_owned());
    }

    // Airline / hotel confirmation locators like "XKLMNP" (5-8 uppercase ASCII letters).
    if allow_letters_only
        && (5..=8).contains(&token.len())
        && token.bytes().all(|b| b.is_ascii_uppercase())
    {
        return Some(token.to_owned());
    }

    None
}

/// Extracts the first clean order, invoice, confirmation, booking, or reference number from text.
pub fn extract_order_number_from_text(text: &str) -> Option<(&'static str, String)> {
    if text.trim().is_empty() {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    let mut best: Option<(usize, &'static str, String)> = None;

    for &(phrase, label, allow_letters_only) in REFERENCE_PHRASES {
        let mut offset = 0;
        while let Some(rel) = lower[offset..].find(phrase) {
            let match_start = offset + rel;
            // Ensure word boundary before phrase.
            let boundary_ok = match_start == 0
                || !lower.as_bytes()[match_start - 1].is_ascii_alphanumeric();
            let after_phrase = match_start + phrase.len();
            offset = after_phrase;
            if !boundary_ok || after_phrase >= text.len() {
                continue;
            }

            let tail = text[after_phrase..].trim_start_matches([' ', ':', '#', '-', '\u{00A0}']);
            let candidate_end = tail
                .find(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | ')' | ']' | '|'))
                .unwrap_or(tail.len());
            let candidate = &tail[..candidate_end];

            // For bare `"order "` / `"invoice "`, require an explicit `#` or digit/hyphenated ID so
            // prose like `"order summary"` or `"invoice attached"` never triggers.
            if (phrase == "order " || phrase == "invoice ")
                && !text[after_phrase..].trim_start().starts_with('#')
                && !candidate.bytes().any(|b| b.is_ascii_digit())
            {
                continue;
            }

            if let Some(code) = clean_reference_token(candidate, allow_letters_only) {
                let better = match &best {
                    None => true,
                    Some((prev_pos, _, _)) => match_start < *prev_pos,
                };
                if better {
                    best = Some((match_start, label, code));
                }
                break;
            }
        }
    }

    best.map(|(_, label, code)| (label, code))
}

/// Extracts `(label, code)` for a thread's order, invoice, confirmation, or tracking reference.
pub fn extract_order_number(
    summary: &Summary,
    triage_detail: Option<&ThreadTriage>,
    detected_glance: Option<&Glance>,
) -> Option<(&'static str, String)> {
    // 1. Structured Wave A summary facts.
    if let Some(facts) = triage_detail.and_then(|t| t.summary.as_ref()).map(|s| &s.facts) {
        for fact in facts {
            let label_lower = fact.label.to_ascii_lowercase();
            for &(needle, display_label) in ORDER_FACT_PATTERNS {
                if label_lower.contains(needle) {
                    let allow_pnr = matches!(display_label, "Confirmation" | "Booking");
                    if let Some(code) = clean_reference_token(&fact.value, allow_pnr) {
                        return Some((display_label, code));
                    }
                }
            }
        }
    }

    // 2. Suggested actions carrying an explicit `CopyCode` payload.
    let triage_actions = summary
        .triage
        .as_ref()
        .map(|r| r.row_actions.as_slice())
        .unwrap_or(&[]);
    let detail_actions = triage_detail
        .map(|t| t.reader_actions.as_slice())
        .unwrap_or(&[]);
    for action in triage_actions.iter().chain(detail_actions.iter()) {
        if action.kind == ActionKind::CopyCode
            && action.live()
            && let Some(raw_code) = action.code.as_deref()
            && let Some(code) = clean_reference_token(raw_code, true)
        {
            let lbl_lower = action.label.to_ascii_lowercase();
            let display_label = if lbl_lower.contains("invoice") {
                "Invoice"
            } else if lbl_lower.contains("order") {
                "Order"
            } else if lbl_lower.contains("track") {
                "Tracking"
            } else if lbl_lower.contains("book") || lbl_lower.contains("reserv") {
                "Booking"
            } else {
                "Confirmation"
            };
            return Some((display_label, code));
        }
    }

    // 3. Deterministic `crate::mail::glance` extraction.
    if let Some(g) = detected_glance {
        match g {
            Glance::Total(total) => {
                if let Some(ref_no) = total.reference.as_deref()
                    && let Some(code) = clean_reference_token(ref_no, false)
                {
                    let label = match total.kind {
                        TotalKind::Invoice => "Invoice",
                        TotalKind::Receipt | TotalKind::Refund => "Order",
                    };
                    return Some((label, code));
                }
            }
            Glance::Flight(flight) => {
                if let Some(conf) = flight.confirmation.as_deref()
                    && let Some(code) = clean_reference_token(conf, true)
                {
                    return Some(("Confirmation", code));
                }
            }
            Glance::Booking(booking) => {
                if let Some(conf) = booking.confirmation.as_deref()
                    && let Some(code) = clean_reference_token(conf, true)
                {
                    return Some(("Booking", code));
                }
            }
            Glance::Package(pkg) => {
                if let Some(num) = pkg.number.as_deref()
                    && let Some(code) = clean_reference_token(num, false)
                {
                    return Some(("Tracking", code));
                }
            }
            Glance::Code(_) => {}
        }
    }

    // 4. Text scan over subject, triage short_summary, and preview.
    if let Some(found) = extract_order_number_from_text(&summary.facts.subject) {
        return Some(found);
    }
    if let Some(short) = summary.triage.as_ref().and_then(|t| t.short_summary.as_deref())
        && let Some(found) = extract_order_number_from_text(short)
    {
        return Some(found);
    }
    extract_order_number_from_text(&summary.facts.preview)
}

// -----------------------------------------------------------------------------
// Category Classification
// -----------------------------------------------------------------------------

const TAX_LEGAL_KEYWORDS: &[&str] = &[
    "1099-nec",
    "1099-misc",
    "1099-k",
    "1099",
    "1098",
    "w-2",
    "w2",
    "w-9",
    "w9",
    "form 1040",
    "schedule k-1",
    "k-1",
    "irs",
    "tax return",
    "tax document",
    "tax statement",
    "tax form",
    "tax filing",
    "tax receipt",
    "vat return",
    "turbotax",
    "h&r block",
    "docusign",
    "hellosign",
    "dropbox sign",
    "pandadoc",
    "signed document",
    "executed agreement",
    "master services agreement",
    "non-disclosure",
    "nda",
    "msa",
    "dpa",
    "legal notice",
    "terms of service",
    "privacy policy",
    "insurance policy",
    "policy renewal",
    "certificate of insurance",
    "articles of incorporation",
    "lease agreement",
    "contract",
    "agreement",
    "compliance",
    "notary",
    "subpoena",
];

const TRAVEL_KEYWORDS: &[&str] = &[
    "boarding pass",
    "flight confirmation",
    "flight receipt",
    "e-ticket",
    "eticket",
    "itinerary",
    "flight",
    "airline",
    "airways",
    "check-in",
    "check-out",
    "hotel",
    "reservation",
    "airbnb",
    "vrbo",
    "expedia",
    "booking.com",
    "hotels.com",
    "kayak",
    "marriott",
    "hilton",
    "hyatt",
    "delta air",
    "united airlines",
    "american airlines",
    "southwest airlines",
    "jetblue",
    "alaska airlines",
    "british airways",
    "lufthansa",
    "air france",
    "amtrak",
    "eurostar",
    "uber",
    "lyft",
    "waymo",
    "hertz",
    "avis",
    "enterprise rent",
    "turo",
    "car rental",
    "trip receipt",
    "ride receipt",
    "train ticket",
    "rail ticket",
    "pnr",
];

const INVOICE_KEYWORDS: &[&str] = &[
    "invoice",
    "billing statement",
    "monthly statement",
    "annual statement",
    "statement ready",
    "statement available",
    "payment due",
    "amount due",
    "balance due",
    "past due",
    "subscription renewal",
    "plan renewal",
    "membership renewal",
    "auto-pay",
    "autopay",
    "utility bill",
    "electric bill",
    "water bill",
    "internet bill",
    "phone bill",
    "bill ready",
    "bill pay",
    "tuition",
    "stripe invoice",
    "quickbooks",
    "xero",
    "freshbooks",
    "aws billing",
    "google cloud billing",
    "vercel invoice",
    "github billing",
    "receipt for your payment",
    "subscription receipt",
];

const ORDER_KEYWORDS: &[&str] = &[
    "order confirmation",
    "thanks for your order",
    "thank you for your order",
    "your order",
    "order #",
    "order number",
    "shipped",
    "out for delivery",
    "delivered",
    "shipment",
    "tracking",
    "package",
    "parcel",
    "return label",
    "refund",
    "purchase",
    "store receipt",
    "receipt from",
    "amazon",
    "apple store",
    "shopify",
    "target",
    "walmart",
    "costco",
    "etsy",
    "ebay",
    "best buy",
    "instacart",
    "doordash",
    "ubereats",
    "grubhub",
];

/// Classifies a receipt/record thread into one of the `Receipts & Records` sub-categories.
pub fn classify_record(
    summary: &Summary,
    triage_detail: Option<&ThreadTriage>,
    detected_glance: Option<&Glance>,
) -> ReceiptCategory {
    let mut corpus = String::with_capacity(
        summary.facts.subject.len() + summary.facts.preview.len() + summary.facts.sender.len() + 64,
    );
    corpus.push_str(&summary.facts.subject);
    corpus.push(' ');
    corpus.push_str(&summary.facts.sender);
    if let Some(addr) = summary.facts.sender_address.as_deref() {
        corpus.push(' ');
        corpus.push_str(addr);
    }
    if let Some(short) = summary.triage.as_ref().and_then(|t| t.short_summary.as_deref()) {
        corpus.push(' ');
        corpus.push_str(short);
    }
    if let Some(why) = summary.triage.as_ref().and_then(|t| t.why.as_deref()) {
        corpus.push(' ');
        corpus.push_str(why);
    }
    corpus.push(' ');
    corpus.push_str(&summary.facts.preview);
    let lower = corpus.to_ascii_lowercase();

    // 1. High-specificity Tax/Legal terms win even when an email also contains "statement" or "receipt".
    if matches_any_keyword(&lower, TAX_LEGAL_KEYWORDS) {
        return ReceiptCategory::TaxLegal;
    }

    // 2. Travel signals from Glance, facts, or travel vocabulary.
    if matches!(
        detected_glance,
        Some(Glance::Flight(_))
            | Some(Glance::Booking(glance::Booking {
                kind: BookingKind::Hotel,
                ..
            }))
    ) || matches_any_keyword(&lower, TRAVEL_KEYWORDS)
    {
        return ReceiptCategory::Travel;
    }

    // 3. Wave A triage suggested actions (`PayInvoice` -> Invoices, `TrackPackage` -> Orders).
    let actions = summary
        .triage
        .as_ref()
        .map(|r| r.row_actions.as_slice())
        .unwrap_or(&[]);
    let reader_actions = triage_detail
        .map(|t| t.reader_actions.as_slice())
        .unwrap_or(&[]);
    let has_action = |kind: ActionKind| {
        actions
            .iter()
            .chain(reader_actions.iter())
            .any(|a| a.kind == kind && a.live())
    };
    if has_action(ActionKind::PayInvoice) {
        return ReceiptCategory::Invoices;
    }
    if has_action(ActionKind::TrackPackage) {
        return ReceiptCategory::Orders;
    }

    // 4. Glance invoice/package cues.
    match detected_glance {
        Some(Glance::Total(total)) if total.kind == TotalKind::Invoice => {
            return ReceiptCategory::Invoices;
        }
        Some(Glance::Package(_)) => {
            return ReceiptCategory::Orders;
        }
        _ => {}
    }

    // 5. Invoices vs Orders text signals (and due_date_ms strongly implies an unpaid invoice/bill).
    if matches_any_keyword(&lower, INVOICE_KEYWORDS)
        || (summary.triage.as_ref().and_then(|t| t.due_date_ms).is_some()
            && !matches_any_keyword(&lower, ORDER_KEYWORDS))
    {
        return ReceiptCategory::Invoices;
    }

    if matches_any_keyword(&lower, ORDER_KEYWORDS)
        || matches!(detected_glance, Some(Glance::Total(_)))
        || summary.facts.category.eq_ignore_ascii_case("Deliveries")
    {
        return ReceiptCategory::Orders;
    }

    ReceiptCategory::Other
}

fn matches_any_keyword(haystack_lower: &str, keywords: &[&str]) -> bool {
    keywords.iter().any(|&kw| contains_word(haystack_lower, kw))
}

fn contains_word(haystack_lower: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return false;
    }
    let bytes = haystack_lower.as_bytes();
    let mut start = 0;
    while let Some(rel) = haystack_lower[start..].find(needle_lower) {
        let pos = start + rel;
        let end = pos + needle_lower.len();
        let left_ok = pos == 0 || !bytes[pos - 1].is_ascii_alphanumeric();
        let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return true;
        }
        start = pos + 1;
        while start < haystack_lower.len() && !haystack_lower.is_char_boundary(start) {
            start += 1;
        }
    }
    false
}

fn find_fact<'a>(facts: &'a [SummaryFact], needles: &[&str]) -> Option<&'a SummaryFact> {
    facts.iter().find(|fact| {
        let lbl = fact.label.to_ascii_lowercase();
        needles.iter().any(|n| lbl.contains(n))
    })
}

fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn ceil_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx < s.len() && !s.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}

// -----------------------------------------------------------------------------
// Record Extraction & View-Model
// -----------------------------------------------------------------------------

/// Ready-to-dispatch quick copy payload for a record's order/invoice/confirmation number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CopyOrderAction {
    pub thread_key: Key,
    /// Human label such as `"Order"`, `"Invoice"`, `"Confirmation"`, `"Booking"`, `"Tracking"`.
    pub label: &'static str,
    /// Verbatim reference code to write to the clipboard (leading `#` already stripped).
    pub code: String,
    /// Toast copy ready for Wave C (`NoticeKind::Info`), e.g. `"Order #ORD-99281 copied"`.
    pub toast_message: String,
}

/// Extracted structured metadata for one thread in the `Receipts & Records` bucket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReceiptRecord {
    pub key: Key,
    /// Original index inside the caller's `&[Summary]` slice.
    pub summary_index: usize,
    pub date_ms: i64,
    pub date_iso: String,
    pub month: YearMonth,
    pub merchant: String,
    pub merchant_key: String,
    pub sender_address: Option<String>,
    pub subject: String,
    pub category: ReceiptCategory,
    pub amount: Option<MoneyAmount>,
    pub order_number: Option<String>,
    pub order_label: &'static str,
    pub due_date_ms: Option<i64>,
    pub due_date_iso: Option<String>,
    pub is_refund: bool,
    pub has_attachment: bool,
    pub unread: bool,
}

/// Parses every monetary span in `text` using the one shared scanner (`scan_amount_spans` +
/// `parse_amount`). Returns `(amount, explicit_plus)` where `explicit_plus` is true when the text
/// wrote a leading `+` sign (e.g. `+$18.50`).
pub(crate) fn parse_amounts_in_text(text: &str) -> Vec<(MoneyAmount, bool)> {
    scan_amount_spans(text)
        .into_iter()
        .filter_map(|(start, end)| {
            let slice = text[start..end].trim();
            let explicit_plus = slice.starts_with('+');
            parse_amount(slice).map(|amt| (amt, explicit_plus))
        })
        .collect()
}

/// True when `lower` describes a refund, reimbursement, or store credit (excluding negations
/// like "no refund" or "non-refundable"). Used only to detect polarity ambiguity — never to flip
/// a charge label into a refund.
fn is_refund_wording(lower: &str) -> bool {
    let cleaned = lower
        .replace("no refunds", "")
        .replace("no refund", "")
        .replace("non-refundable", "")
        .replace("nonrefundable", "")
        .replace("not refundable", "");
    contains_word(&cleaned, "refund")
        || contains_word(&cleaned, "refunded")
        || contains_word(&cleaned, "reimbursement")
        || contains_word(&cleaned, "reimbursed")
        || contains_word(&cleaned, "chargeback")
        || contains_word(&cleaned, "reversal")
        || cleaned.contains("credit memo")
        || cleaned.contains("store credit")
        || contains_word(&cleaned, "credited")
}

/// True when `lower` describes a charge or amount owed.
fn is_charge_wording(lower: &str) -> bool {
    contains_word(lower, "paid")
        || contains_word(lower, "charged")
        || contains_word(lower, "due")
        || contains_word(lower, "invoice")
}

/// Display and safety context for deciding each receipt's single authoritative amount.
/// Demo mail and real mail run through the exact same rule (no demo-only bypass).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AmountContext {
    pub ai_row_summaries: bool,
    pub sorts_new_mail: bool,
    /// Lowercased addresses belonging to the user's own accounts/identities so replies written by
    /// the user never become recorded spend.
    pub own_addresses: HashSet<String>,
    /// Lowercased sender addresses currently held as unscreened new senders.
    pub unscreened_senders: HashSet<String>,
}

impl Default for AmountContext {
    fn default() -> Self {
        Self {
            ai_row_summaries: true,
            sorts_new_mail: true,
            own_addresses: HashSet::new(),
            unscreened_senders: HashSet::new(),
        }
    }
}

/// Short allow-list of explicit compound charge/total labels that may stand directly beside an
/// amount in Receipts. Bare `"payment"` and bare `"total"` are intentionally excluded from this
/// list (bare `"total"` is only allowed at the beginning of a line or sentence).
const STRICT_CHARGE_LABELS: &[&str] = &[
    "grand total",
    "order total",
    "invoice total",
    "total charged",
    "total paid",
    "total due",
    "amount charged",
    "amount paid",
    "amount due",
    "payment due",
    "you paid",
    // Non-English total/due labels the engine already reads (`owed.rs`).
    "rechnungsbetrag",
    "gesamtbetrag",
    "gesamtsumme",
    "zahlbetrag",
    "montant total",
    "montant payé",
    "total ttc",
    "importe total",
    "importo totale",
    "totaalbedrag",
    "valor total",
];

/// Bare total labels that ONLY count at the beginning of a line or sentence (no preceding word,
/// so `"Item total"`, `"Merchandise total"`, `"You saved a total of"`, `"Est. total"` never match).
const STRICT_BARE_TOTAL_LABELS: &[&str] = &[
    "total amount",
    "total",
    "totaal",
    "totalt",
    "yhteensä",
];

/// Short allow-list of explicit compound refund labels that may stand directly beside an amount.
const STRICT_REFUND_LABELS: &[&str] = &[
    "amount refunded",
    "total refunded",
    "refund amount",
    "refund issued",
    "issued a refund",
    "refunded",
];

/// Bare refund label that ONLY counts at the beginning of a line or sentence (so `"for a full
/// refund of $120.00"` or `"request a refund of $49.00"` never turns a purchase into a refund).
const STRICT_BARE_REFUND_LABELS: &[&str] = &["refund"];

/// Exact normalized `SummaryFact` labels accepted for charge vs refund amounts.
const STRICT_FACT_CHARGE_LABELS: &[&str] = &[
    "total",
    "order total",
    "grand total",
    "invoice total",
    "total paid",
    "total charged",
    "amount paid",
    "amount charged",
    "amount due",
    "total due",
];

const STRICT_FACT_REFUND_LABELS: &[&str] = &[
    "refund",
    "refund amount",
    "amount refunded",
    "total refunded",
];

/// True when the conversation's newest message was written by the user themselves (Rule 6).
fn newest_is_from_me(summary: &Summary, ctx: &AmountContext) -> bool {
    if summary.facts.sender.trim().eq_ignore_ascii_case("me") {
        return true;
    }
    if !summary.people.is_empty() && summary.people.iter().all(|p| p.me) {
        return true;
    }
    if let Some(addr) = summary.facts.sender_address.as_deref() {
        let low = addr.trim().to_ascii_lowercase();
        if ctx.own_addresses.contains(&low) {
            return true;
        }
        if summary.people.iter().any(|p| {
            p.me && p.address.as_deref().is_some_and(|a| a.trim().eq_ignore_ascii_case(&low))
        }) {
            return true;
        }
    }
    false
}

/// True when the sender is currently held as an unscreened new sender.
fn sender_is_unscreened(summary: &Summary, ctx: &AmountContext) -> bool {
    if ctx.unscreened_senders.is_empty() {
        return false;
    }
    let addr = summary.facts.sender_address.as_deref().or_else(|| {
        summary
            .people
            .iter()
            .find(|p| p.sender && !p.me)
            .and_then(|p| p.address.as_deref())
    });
    addr.is_some_and(|a| ctx.unscreened_senders.contains(&a.trim().to_ascii_lowercase()))
}

/// True when the email describes a failed, declined, cancelled, voided, or uncharged transaction,
/// a temporary authorization hold, a quote/pro-forma, or an abandoned cart.
fn is_failed_or_canceled(summary: &Summary) -> bool {
    let subj = summary.facts.subject.to_ascii_lowercase();
    let prev = summary.facts.preview.to_ascii_lowercase();
    let ai = summary
        .triage
        .as_ref()
        .and_then(|t| t.short_summary.as_deref())
        .unwrap_or("")
        .to_ascii_lowercase();
    let combined = format!("{subj} {prev} {ai}");

    const FAIL_WORDS: &[&str] = &[
        "failed",
        "declined",
        "unsuccessful",
        "rejected",
        "bounced",
        "dishonored",
        "dishonoured",
        "canceled",
        "cancelled",
        "void",
        "voided",
        "reversed",
        "disputed",
        "chargeback",
        "quote",
        "proforma",
    ];
    if FAIL_WORDS.iter().any(|w| contains_word(&combined, w)) {
        return true;
    }

    const FAIL_PHRASES: &[&str] = &[
        "not charged",
        "wasn't charged",
        "was not charged",
        "were not charged",
        "weren't charged",
        "have not been charged",
        "haven't been charged",
        "will not be charged",
        "won't be charged",
        "not been charged",
        "no charge",
        "could not process",
        "couldn't process",
        "unable to process",
        "could not be processed",
        "couldn't be processed",
        "could not charge",
        "couldn't charge",
        "unable to charge",
        "could not collect",
        "unable to collect",
        "could not complete",
        "unable to complete",
        "payment issue",
        "payment problem",
        "payment error",
        "billing issue",
        "billing error",
        "update your payment",
        "update payment method",
        "retry payment",
        "card was declined",
        "card declined",
        "card expired",
        "expired card",
        "insufficient funds",
        "transaction failed",
        "transaction declined",
        "authorization hold",
        "temporary hold",
        "pre-authorization",
        "preauthorization",
        "pending authorization",
        "pro forma",
        "abandoned cart",
        "left in your cart",
        "still in your cart",
        "in your cart",
        "in your bag",
        "complete your purchase",
        "finish your order",
        "free trial",
        "trial ends",
        "trial ending",
        "trial expires",
        "will be charged",
        "upcoming charge",
        "upcoming renewal",
        "price estimate",
        "cost estimate",
        "repair estimate",
        "your estimate",
    ];
    FAIL_PHRASES.iter().any(|p| combined.contains(p))
}

/// True when the email is a statement, balance notice, payment to a credit/debit card, bank/card
/// issuer alert, gift-card reload/balance, or incoming payout/transfer: these repeat individual
/// charges already counted elsewhere or represent non-spend money movement.
fn is_statement_or_balance(summary: &Summary) -> bool {
    let subj = summary.facts.subject.to_ascii_lowercase();
    let prev = summary.facts.preview.to_ascii_lowercase();
    let ai = summary
        .triage
        .as_ref()
        .and_then(|t| t.short_summary.as_deref())
        .unwrap_or("")
        .to_ascii_lowercase();
    let from = summary
        .facts
        .sender_address
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    let sender_name = summary.facts.sender.to_ascii_lowercase();
    let combined = format!("{subj} {prev} {ai}");

    // Anything called a statement is excluded.
    if contains_word(&combined, "statement")
        || contains_word(&combined, "statements")
        || combined.contains("kontoauszug")
        || combined.contains("relevé de compte")
        || combined.contains("estado de cuenta")
        || combined.contains("estratto conto")
    {
        return true;
    }

    const BALANCE_AND_CARD_PHRASES: &[&str] = &[
        "ending balance",
        "closing balance",
        "opening balance",
        "previous balance",
        "current balance",
        "new balance",
        "statement balance",
        "account balance",
        "available balance",
        "remaining balance",
        "balance due",
        "total balance",
        "principal balance",
        "gift card balance",
        "card balance",
        "your balance",
        "pay your balance",
        "credit limit",
        "available credit",
        "minimum payment",
        "minimum due",
        "autopay",
        "auto-pay",
        "auto pay",
        "credit card payment",
        "card payment",
        "payment to your",
        "applied to your card",
        "applied to your account",
        "for your platinum card",
        "for your gold card",
        "for your credit card",
        "for your card ending",
        "bill pay",
        "gift card",
        "checking account",
        "savings account",
        // Incoming payouts, deposits, and transfers are not spend.
        "direct deposit",
        "payout",
        "you received",
        "sent you",
        "paid you",
        "wire transfer",
        "bank transfer",
        "ach transfer",
        "transferred to your",
        "deposited into",
        "payroll",
        "dividend",
        "interest earned",
        "cashback",
        "cash back",
        "reward points",
        "rewards earned",
    ];
    if BALANCE_AND_CARD_PHRASES.iter().any(|p| combined.contains(p)) {
        return true;
    }

    // Payments to a credit/debit card or account.
    if (combined.contains("thank you for your payment")
        || combined.contains("received your payment")
        || combined.contains("payment posted")
        || combined.contains("payment was posted")
        || combined.contains("scheduled payment"))
        && (contains_word(&combined, "card") || contains_word(&combined, "account"))
    {
        return true;
    }

    // Banks and card issuers send statements, card payments, transfers, and balance notices.
    const CARD_ISSUERS: &[&str] = &[
        "bank",
        "american express",
        "americanexpress",
        "amex",
        "chase",
        "citibank",
        "citi.com",
        "capital one",
        "capitalone",
        "discover",
        "barclaycard",
        "barclays",
        "wells fargo",
        "wellsfargo",
        "hsbc",
        "apple card",
        "synchrony",
        "credit union",
    ];
    let sender_blob = format!("{sender_name} {from}");
    if CARD_ISSUERS.iter().any(|k| sender_blob.contains(k)) {
        return true;
    }

    false
}

/// True when `before` (the text preceding a bare label, with trailing spaces/tabs removed)
/// starts a line or sentence — never preceded by another word or an abbreviation like `"Est."`.
fn at_line_or_sentence_start(before: &str) -> bool {
    let trimmed = before.trim_end_matches([' ', '\t']);
    if trimmed.is_empty() {
        return true;
    }
    let Some(last) = trimmed.chars().next_back() else {
        return true;
    };
    if matches!(last, '\n' | '\r' | '!' | '?' | '|' | '·' | '•' | ';') {
        return true;
    }
    if last == '.' {
        let word_before_dot = trimmed[..trimmed.len() - 1]
            .split(|c: char| !c.is_alphanumeric())
            .next_back()
            .unwrap_or("");
        const ABBREVS: &[&str] = &[
            "est", "approx", "min", "max", "orig", "prev", "sub", "avg",
            "incl", "excl", "no", "ref", "acct", "bal", "stmt",
        ];
        return !ABBREVS.contains(&word_before_dot);
    }
    false
}

/// True when `before` ends with a currency-symbol money token (e.g. `£3.20`, `$4.32`, `-$5.00`),
/// which occurs immediately before capitalized `Total` when `text::preview` collapses an HTML or
/// plain-text receipt table's newlines (`</tr><tr>`) into single spaces.
fn ends_with_currency_amount(before: &str) -> bool {
    let trimmed = before.trim_end_matches([' ', '\t']);
    let last_token = trimmed.split_whitespace().next_back().unwrap_or("");
    let tok = last_token.trim_end_matches([',', ';']);
    if tok.len() < 2 {
        return false;
    }
    let mut chars = tok.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let rest = if matches!(first, '-' | '+') {
        match chars.next() {
            Some(c) if matches!(c, '$' | '£' | '€' | '¥') => chars.as_str(),
            _ => return false,
        }
    } else if matches!(first, '$' | '£' | '€' | '¥') {
        chars.as_str()
    } else {
        return false;
    };
    !rest.is_empty()
        && rest.chars().next().is_some_and(|c| c.is_ascii_digit())
        && rest.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | ','))
}

/// True when the text immediately following an amount span marks it as a range, rate, open-ended
/// threshold, pre-tax subtotal, or promo/savings rather than a charged total (e.g. `$19.99/month`,
/// `$10-$20`, `$50+`, `$50 or more`, `$25 off`, `$48.00 before tax`).
fn has_disqualifying_amount_suffix(after: &str) -> bool {
    let trimmed = after.trim_start_matches([' ', '\t']);
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.starts_with('+') || trimmed.starts_with('/') {
        return true;
    }
    // Range like "$10-$20" or "$10 - $20" or "$10–$20".
    if let Some(rest) = trimmed
        .strip_prefix('-')
        .or_else(|| trimmed.strip_prefix('\u{2013}'))
        .or_else(|| trimmed.strip_prefix('\u{2014}'))
    {
        let next = rest.trim_start_matches([' ', '\t']);
        if next.chars().next().is_some_and(|c| c.is_ascii_digit() || matches!(c, '$' | '£' | '€' | '¥')) {
            return true;
        }
    }
    let lower = trimmed.to_ascii_lowercase();
    const BAD_SUFFIXES: &[&str] = &[
        "per ",
        "each",
        "or more",
        "or above",
        "or over",
        "off",
        "savings",
        "saved",
        "discount",
        "cashback",
        "cash back",
        "bonus",
        "reward",
        "minimum",
        "before tax",
        "plus tax",
        "excluding tax",
        "excl. tax",
        "ex vat",
        "before shipping",
        "plus shipping",
        "before fees",
        "to $",
        "to £",
        "to €",
        "to ¥",
    ];
    for suf in BAD_SUFFIXES {
        if let Some(rest) = lower.strip_prefix(suf) {
            if suf.ends_with(' ')
                || suf.ends_with('$')
                || suf.ends_with('£')
                || suf.ends_with('€')
                || suf.ends_with('¥')
                || rest.is_empty()
                || !rest.chars().next().is_some_and(char::is_alphanumeric)
            {
                return true;
            }
        }
    }
    false
}

/// Checks whether the text directly before `span_start` ends with an allow-listed label followed
/// by at most a colon / dash / `"of"` / `"is"` / `"was"` and whitespace — NO intervening words.
/// Returns `Some(is_refund)` when strictly matched.
fn strict_label_before_amount(text: &str, span_start: usize) -> Option<bool> {
    let prefix = text[..span_start].trim_end_matches([' ', '\t']);
    // Strip at most one punctuation separator (`:`, `-`, `—`, `–`) directly before the amount.
    let prefix = prefix
        .trim_end_matches(|c: char| matches!(c, ':' | '-' | '\u{2014}' | '\u{2013}'))
        .trim_end_matches([' ', '\t']);
    if prefix.is_empty() {
        return None;
    }
    let lower = prefix.to_ascii_lowercase();

    // Allow at most one tiny connector word (`of`, `is`, `was`) between the label and the amount.
    let mut candidates: Vec<&str> = vec![lower.as_str()];
    for conn in [" of", " is", " was"] {
        if let Some(stripped) = lower.strip_suffix(conn) {
            let trimmed = stripped
                .trim_end_matches([' ', '\t'])
                .trim_end_matches(|c: char| matches!(c, ':' | '-' | '\u{2014}' | '\u{2013}'))
                .trim_end_matches([' ', '\t']);
            if !trimmed.is_empty() {
                candidates.push(trimmed);
            }
        }
    }

    fn word_boundary_before<'a>(s: &'a str, label: &str) -> Option<&'a str> {
        let before = s.strip_suffix(label)?;
        if before.chars().next_back().is_some_and(char::is_alphanumeric) {
            return None;
        }
        Some(before.trim_end_matches([' ', '\t']))
    }

    fn last_two_words(before: &str) -> (&str, &str) {
        let mut iter = before
            .split(|c: char| !c.is_alphanumeric() && c != '-')
            .filter(|w| !w.is_empty())
            .rev();
        let w1 = iter.next().unwrap_or("");
        let w2 = iter.next().unwrap_or("");
        (w1, w2)
    }

    // Disqualified immediate modifier before a compound label (e.g. "Original order total",
    // "Estimated order total", "Minimum payment due", "If you paid").
    const BAD_TOTAL_MODS: &[&str] = &[
        "sub",
        "sub-",
        "original",
        "previous",
        "prior",
        "estimated",
        "estimate",
        "est",
        "approx",
        "approximate",
        "projected",
        "expected",
        "minimum",
        "min",
        "maximum",
        "max",
        "statement",
        "account",
        "card",
        "balance",
        "savings",
        "credit",
        "reward",
        "rewards",
        "points",
        "item",
        "items",
        "merchandise",
        "shipping",
        "delivery",
        "tax",
        "tip",
        "discount",
        "coupon",
        "promo",
        "partial",
        "remaining",
        "pending",
        "suggested",
        "recommended",
        "deposit",
        "limit",
        "available",
        "over",
        "under",
        "above",
        "below",
        "up",
        "than",
        "if",
        "when",
        "whether",
        "unless",
        "before",
        "would",
        "could",
        "might",
        "may",
        "not",
        "no",
        "never",
    ];
    const BAD_CONDITIONAL_PRE: &[&str] = &[
        "if", "when", "unless", "once", "over", "under", "above", "below", "minimum", "reach",
        "reaches", "exceeds", "than",
    ];
    const BAD_REFUND_MODS: &[&str] = &[
        "no", "non", "non-", "not", "without", "if", "when", "unless", "be", "for", "a", "full",
        "eligible", "potential", "max", "maximum", "up", "request", "claim", "possible", "could",
        "would", "might", "may", "will",
    ];

    for cand in candidates {
        for &label in STRICT_REFUND_LABELS {
            if let Some(before) = word_boundary_before(cand, label) {
                let (prev_word, _) = last_two_words(before);
                if BAD_REFUND_MODS.contains(&prev_word) {
                    return None;
                }
                return Some(true);
            }
        }
        for &label in STRICT_BARE_REFUND_LABELS {
            if let Some(before) = word_boundary_before(cand, label) {
                if at_line_or_sentence_start(before) {
                    return Some(true);
                }
                return None;
            }
        }
        for &label in STRICT_CHARGE_LABELS {
            if let Some(before) = word_boundary_before(cand, label) {
                let (prev_word, prev2) = last_two_words(before);
                if BAD_TOTAL_MODS.contains(&prev_word) {
                    return None;
                }
                if matches!(prev_word, "your" | "the") && BAD_CONDITIONAL_PRE.contains(&prev2) {
                    return None;
                }
                return Some(false);
            }
        }
        for &label in STRICT_BARE_TOTAL_LABELS {
            if let Some(before) = word_boundary_before(cand, label) {
                if at_line_or_sentence_start(before) {
                    return Some(false);
                }
                // Collapsed HTML/plain-text table row: previous line ended with a currency amount
                // (e.g. `"Cardamom bun £3.20 Total £10.00"`), and the label itself is capitalized.
                let label_word_count = label.split_whitespace().count();
                let label_capitalized = prefix
                    .split_whitespace()
                    .rev()
                    .skip_while(|w| {
                        let wl = w.trim_end_matches([':', '-', '\u{2014}', '\u{2013}']).to_ascii_lowercase();
                        matches!(wl.as_str(), "of" | "is" | "was")
                    })
                    .nth(label_word_count.saturating_sub(1))
                    .and_then(|w| w.chars().next())
                    .is_some_and(char::is_uppercase);
                if label_capitalized && ends_with_currency_amount(before) {
                    return Some(false);
                }
                return None;
            }
        }
    }
    None
}

/// True when `preview` looks cut off at a preview boundary (200/300 chars or trailing ellipsis)
/// AND the amount span ending at `span_end` touches the cut-off end — so a mid-number split like
/// `"Total paid: £64.95"` -> `"Total paid: £64"` or `"Total paid: £64."` is never read as £64.00.
fn touches_truncated_preview_end(preview: &str, span_end: usize) -> bool {
    let trimmed = preview.trim_end();
    let tail = preview[span_end..].trim_end();
    let ends_with_ellipsis = trimmed.ends_with('\u{2026}') || trimmed.ends_with("...");
    let looks_cut_off = ends_with_ellipsis || trimmed.chars().count() >= 195;
    if !looks_cut_off {
        return false;
    }
    tail.is_empty() || tail == "." || tail == "," || tail == "\u{2026}" || tail == "..."
}

/// Scans `(text, is_preview)` slices for amounts standing directly beside an allow-listed Receipts label.
/// - An amount touching the end of a cut-off preview (`touches_truncated_preview_end`) returns `None`.
/// - Any labeled `$0.00` cancels the email (returns `None`, e.g. `"Order total: $49.00 ... Total paid: $0.00"`).
/// - A negative/bracketed amount beside a charge label (e.g. `"Your order total ($48.00)"`) returns `None`
///   rather than flipping sign into a refund.
/// - Two different labeled amounts return `None`.
fn extract_strict_labeled_amount(texts: &[(&str, bool)]) -> Option<MoneyAmount> {
    let mut found: Option<MoneyAmount> = None;
    for &(text, is_preview) in texts {
        for (start, end) in scan_amount_spans(text) {
            let Some(label_is_refund) = strict_label_before_amount(text, start) else {
                continue;
            };
            if is_preview && touches_truncated_preview_end(text, end) {
                return None;
            }
            if has_disqualifying_amount_suffix(&text[end..]) {
                return None;
            }
            let slice = text[start..end].trim();
            let Some(mut amt) = parse_amount(slice) else {
                continue;
            };
            // Rule 4: any allow-listed label at $0.00 cancels any other total (e.g. fully
            // coupon-covered order or unpaid $0.00 paid + due invoice).
            if amt.minor_units == 0 {
                return None;
            }
            // Rule 5: sign comes ONLY from the label; a bracketed or negative amount beside a
            // charge label is never treated as a refund (nor guessed positive).
            if !label_is_refund && amt.is_refund {
                return None;
            }
            if label_is_refund {
                mark_refund(&mut amt);
            }
            match &found {
                None => found = Some(amt),
                Some(prev) => {
                    if prev.currency != amt.currency
                        || prev.minor_units != amt.minor_units
                        || prev.is_refund != amt.is_refund
                    {
                        return None;
                    }
                }
            }
        }
    }
    found
}

/// Finds an exact normalized `SummaryFact` (no substring matching).
/// Rejects `$0.00` (cancelling the call) and rejects negative/bracketed charge facts.
fn find_exact_amount_fact(facts: &[SummaryFact]) -> Option<(MoneyAmount, bool)> {
    let mut found: Option<(MoneyAmount, bool)> = None;
    for fact in facts {
        let norm: String = fact
            .label
            .trim()
            .trim_end_matches(':')
            .to_ascii_lowercase()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let is_refund = if STRICT_FACT_REFUND_LABELS.contains(&norm.as_str()) {
            true
        } else if STRICT_FACT_CHARGE_LABELS.contains(&norm.as_str()) {
            false
        } else {
            continue;
        };
        let Some(mut amt) = parse_amount(&fact.value) else {
            continue;
        };
        if amt.minor_units == 0 {
            return None;
        }
        if !is_refund && amt.is_refund {
            return None;
        }
        if is_refund {
            mark_refund(&mut amt);
        }
        match &found {
            None => found = Some((amt, is_refund)),
            Some((prev, prev_ref)) => {
                if prev.currency != amt.currency
                    || prev.minor_units != amt.minor_units
                    || *prev_ref != is_refund
                {
                    return None;
                }
            }
        }
    }
    found
}

thread_local! {
    /// Per-summary cache of `glance::read` results for Receipts & Records so rebuilding a 1,000+
    /// receipt snapshot when one email changes runs `glance::read` only for the changed summary.
    static RECEIPT_GLANCE_CACHE: std::cell::RefCell<HashMap<Key, (u64, Option<Glance>)>> =
        std::cell::RefCell::new(HashMap::new());
    #[cfg(test)]
    static RECEIPT_GLANCE_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn cached_glance_read(summary: &Summary, source: &GlanceSource<'_>) -> Option<Glance> {
    use std::hash::{Hash as _, Hasher as _};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    summary.facts.subject.hash(&mut h);
    summary.facts.sender_address.hash(&mut h);
    summary.facts.preview.hash(&mut h);
    summary.facts.date.hash(&mut h);
    let sig = h.finish();

    RECEIPT_GLANCE_CACHE.with(|cell| {
        let mut map = cell.borrow_mut();
        if let Some((prev_sig, cached)) = map.get(&summary.key)
            && *prev_sig == sig
        {
            return cached.clone();
        }
        #[cfg(test)]
        RECEIPT_GLANCE_READS.with(|c| c.set(c.get() + 1));
        let computed = glance::read(source);
        if map.len() >= 8_192 {
            map.clear();
        }
        map.insert(summary.key.clone(), (sig, computed.clone()));
        computed
    })
}

impl ReceiptRecord {
    /// Extracts merchant, amount, order/confirmation number, due date, category, and local calendar
    /// month from a Wave A `Summary` (optionally enriched with full `ThreadTriage` facts).
    pub fn from_summary(
        summary_index: usize,
        summary: &Summary,
        triage_detail: Option<&ThreadTriage>,
        clock: &LocalClock,
    ) -> Self {
        Self::from_summary_with_context(
            summary_index,
            summary,
            triage_detail,
            clock,
            &AmountContext::default(),
        )
    }

    /// Same as [`ReceiptRecord::from_summary`], reconciling the single decided amount against the
    /// exact row wording controlled by `ctx` (`ai_row_summaries`, `sorts_new_mail`).
    pub fn from_summary_with_context(
        summary_index: usize,
        summary: &Summary,
        triage_detail: Option<&ThreadTriage>,
        clock: &LocalClock,
        ctx: &AmountContext,
    ) -> Self {
        let glance_source = GlanceSource {
            subject: &summary.facts.subject,
            from: summary.facts.sender_address.as_deref(),
            text: &summary.facts.preview,
            html: None,
            authenticated: None,
            date_ms: summary.facts.date,
        };
        let detected_glance = cached_glance_read(summary, &glance_source);

        let (merchant, merchant_key) = extract_merchant(summary, triage_detail);
        let category = classify_record(summary, triage_detail, detected_glance.as_ref());
        let amount = extract_record_amount(
            summary,
            triage_detail,
            ctx,
        );
        let is_refund = amount.as_ref().is_some_and(|a| a.is_refund)
            || (amount.is_none()
                && (matches!(
                    detected_glance,
                    Some(Glance::Total(ref t)) if t.kind == TotalKind::Refund
                ) || is_refund_wording(&summary.facts.subject.to_ascii_lowercase())));

        let (order_label, order_number) =
            match extract_order_number(summary, triage_detail, detected_glance.as_ref()) {
                Some((label, code)) => (label, Some(code)),
                None => ("Order", None),
            };

        // A date-only deadline, and a date read off the mail, are civil dates kept at UTC midnight:
        // written as they are, never through the person's zone (which made them a day early west
        // of Greenwich).
        let due = summary
            .triage
            .as_ref()
            .and_then(|t| t.due_date_ms.map(|ms| (ms, t.due_date_only)))
            .or_else(|| match detected_glance {
                Some(Glance::Total(ref t)) => t.due.map(|w| (w.ms, true)),
                _ => None,
            });
        let due_date_ms = due.map(|(ms, _)| ms);
        let due_date_iso = due.map(|(ms, civil)| format_iso_date(ms, if civil { &UTC } else { clock }));

        let sender_address = summary.facts.sender_address.clone().or_else(|| {
            summary
                .people
                .iter()
                .find(|p| p.sender)
                .and_then(|p| p.address.clone())
        });

        Self {
            key: summary.key.clone(),
            summary_index,
            date_ms: summary.facts.date,
            date_iso: format_iso_date(summary.facts.date, clock),
            month: YearMonth::from_ms(summary.facts.date, clock),
            merchant,
            merchant_key,
            sender_address,
            subject: summary.facts.subject.clone(),
            category,
            amount,
            order_number,
            order_label,
            due_date_ms,
            due_date_iso,
            is_refund,
            has_attachment: summary.facts.attachment,
            unread: summary.facts.unread,
        }
    }

    /// Builds a quick copy-order-number action if this record carries an extracted order, invoice,
    /// confirmation, booking, or tracking code.
    pub fn copy_order_action(&self) -> Option<CopyOrderAction> {
        let code = self.order_number.as_ref()?;
        Some(CopyOrderAction {
            thread_key: self.key.clone(),
            label: self.order_label,
            code: code.clone(),
            toast_message: format!("{} #{code} copied", self.order_label),
        })
    }
}

/// Decides the single authoritative amount for a receipt — shared by the list row, month totals,
/// Export dialog, CSV, detail badge, and VoiceOver.
///
/// Strict allow-list rule (in doubt, `None`):
/// 1. Safety & ownership (Rule 6): reject impostors, warnings, drafts, user-authored newest
///    messages (`from_me`), unscreened senders, phone-cancel scams, and tender mail.
/// 2. Statements & balances (Rule 3): reject bank, card, and gift-card statements/balances so
///    individual purchases are never double-counted.
/// 3. Polarity purity (Rule 2): reject emails mixing refund and payment/charge words together.
/// 4. Strict allow-listed sources ONLY (Rule 1):
///    - Exact normalized `SummaryFact` label (`find_exact_amount_fact`), OR
///    - Short allow-listed label standing directly beside the money in `subject`/`preview`
///      (at most `:`, `-`, `of`, `is`, `was`, or space — any word in between yields `None`; two
///      different labeled amounts yield `None`; `$0.00` yields `None`), OR
///    - Live `PayInvoice` suggested action with one unambiguous non-zero amount.
/// 5. Full visible-row + unconditional subject reconciliation (Rule 5) using the one shared
///    parser (`scan_amount_spans` + `parse_amount`).
fn extract_record_amount(
    summary: &Summary,
    triage_detail: Option<&ThreadTriage>,
    ctx: &AmountContext,
) -> Option<MoneyAmount> {
    // Rule 6 & safety gates.
    if summary.impostor.is_some()
        || summary.warning.is_some()
        || summary.facts.draft
        || newest_is_from_me(summary, ctx)
        || sender_is_unscreened(summary, ctx)
    {
        return None;
    }
    let subj_lower = summary.facts.subject.to_ascii_lowercase();
    let prev_lower = summary.facts.preview.to_ascii_lowercase();
    if glance::undone_by_phone(&prev_lower)
        || glance::undone_by_phone(&subj_lower)
        || inbox_core::tender::tender([summary.facts.subject.as_str(), summary.facts.preview.as_str()])
    {
        return None;
    }

    // Rule 3: failed/declined/canceled/voided/uncharged emails, statements, balances,
    // card payments, and incoming payouts never count as spend.
    if is_failed_or_canceled(summary) || is_statement_or_balance(summary) {
        return None;
    }

    // Rule 1: strict allow-list candidate only; sign comes ONLY from the label beside the money.
    let candidate = strict_candidate_amount(summary, triage_detail)?;
    if candidate.minor_units == 0 {
        return None;
    }

    // Polarity guard (never flips sign — rejects when loose refund/charge words disagree with
    // the label's sign, so a hotel refund policy never flips positive spend negative and a
    // refund email with a bare "Total:" never counts as positive spend).
    let email_lower = format!("{subj_lower} {prev_lower}");
    let email_has_refund = is_refund_wording(&email_lower);
    let email_has_charge = is_charge_wording(&email_lower);
    if (email_has_refund && email_has_charge)
        || (candidate.is_refund && email_has_charge)
        || (!candidate.is_refund && email_has_refund)
    {
        return None;
    }

    // Rule 5: reconcile against subject unconditionally + visible row text.
    reconcile_visible_amount(summary, candidate, ctx)
}

fn strict_candidate_amount(
    summary: &Summary,
    triage_detail: Option<&ThreadTriage>,
) -> Option<MoneyAmount> {
    // 1. Exact allow-listed `SummaryFact` (from cached full `ThreadTriage`).
    if let Some(facts) = triage_detail.and_then(|t| t.summary.as_ref()).map(|s| &s.facts)
        && let Some((amt, _)) = find_exact_amount_fact(facts)
    {
        return Some(amt);
    }

    // 2. Short allow-listed label standing directly beside the money in subject / preview.
    if let Some(amt) = extract_strict_labeled_amount(&[
        (&summary.facts.subject, false),
        (&summary.facts.preview, true),
    ]) {
        return Some(amt);
    }

    // 3. Confirmed live `PayInvoice` suggested action (e.g. `"Pay $42.10"`).
    let actions = summary
        .triage
        .as_ref()
        .map(|r| r.row_actions.as_slice())
        .unwrap_or(&[]);
    let detail_actions = triage_detail
        .map(|t| t.reader_actions.as_slice())
        .unwrap_or(&[]);
    for action in actions.iter().chain(detail_actions.iter()) {
        if action.kind == ActionKind::PayInvoice
            && action.live()
            && let Some(amt) = parse_strict_action_amount(action)
            && !amt.is_refund
            && amt.minor_units > 0
        {
            return Some(amt);
        }
    }

    None
}

/// Parses an unambiguous non-zero amount from a live `PayInvoice` action label/detail.
fn parse_strict_action_amount(action: &SuggestedAction) -> Option<MoneyAmount> {
    let parse_one = |s: &str| -> Option<MoneyAmount> {
        let stripped = s
            .trim()
            .strip_prefix("Pay ")
            .or_else(|| s.trim().strip_prefix("pay "))
            .unwrap_or(s.trim());
        if let Some(amt) = parse_amount(stripped) {
            return (amt.minor_units != 0).then_some(amt);
        }
        let found = parse_amounts_in_text(s);
        if found.len() == 1 {
            let amt = found.into_iter().next()?.0;
            (amt.minor_units != 0).then_some(amt)
        } else {
            None
        }
    };
    parse_one(&action.label).or_else(|| action.detail.as_deref().and_then(parse_one))
}

/// Ensures `candidate` does not contradict `summary.facts.subject` (Rule 5 — always compared,
/// since VoiceOver speaks it and post-strip rows may show it) or any visible row words.
pub(crate) fn reconcile_visible_amount(
    summary: &Summary,
    candidate: MoneyAmount,
    ctx: &AmountContext,
) -> Option<MoneyAmount> {
    if candidate.minor_units == 0 {
        return None;
    }
    let ai_summary = inbox_engine::ai::row_line::line(
        summary,
        ctx.ai_row_summaries,
        ctx.sorts_new_mail,
        crate::mail::smart::of_row,
    );
    let mut visible_parts: Vec<String> = Vec::with_capacity(3);
    // Rule 5: ALWAYS compare against the subject, regardless of `subject_adds_context`.
    if !summary.facts.subject.is_empty() {
        visible_parts.push(summary.facts.subject.clone());
    }
    match ai_summary {
        Some(ai_raw) => {
            visible_parts.push(crate::parts::rows::cap_chars(ai_raw, 320).to_owned());
        }
        None => {
            visible_parts.push(crate::parts::rows::snippet(summary).to_owned());
        }
    }

    let combined_lower = visible_parts.join(" ").to_ascii_lowercase();
    let mentions_refund = is_refund_wording(&combined_lower);
    let mentions_charge = is_charge_wording(&combined_lower);
    // Rule 2: mixed refund + payment/charge words -> None; polarity mismatch -> None.
    if mentions_refund && mentions_charge {
        return None;
    }
    if candidate.is_refund && mentions_charge {
        return None;
    }
    if !candidate.is_refund && mentions_refund {
        return None;
    }

    for part in &visible_parts {
        for (mentioned, explicit_plus) in parse_amounts_in_text(part) {
            if mentioned.currency != candidate.currency
                || mentioned.minor_units.abs() != candidate.minor_units.abs()
            {
                return None;
            }
            if (mentioned.is_refund && !candidate.is_refund)
                || (explicit_plus && candidate.is_refund)
            {
                return None;
            }
        }
    }
    Some(candidate)
}

fn mark_refund(amt: &mut MoneyAmount) {
    amt.is_refund = true;
    if amt.minor_units > 0 {
        amt.minor_units = -amt.minor_units;
    }
}

/// Quiet label for receipts in a month whose amount was left empty (unsure/none).
pub fn without_amount_label(count: usize) -> Option<String> {
    (count > 0).then(|| format!("{count} without an amount"))
}

/// Plain note for the Export dialog stating that summed totals are not complete ledgers.
pub fn export_incomplete_sum_note(visible_count: usize, missing_count: usize) -> Option<String> {
    if visible_count == 0 {
        return None;
    }
    if missing_count == 0 {
        Some("Totals are read from email previews and may not be complete.".to_owned())
    } else if missing_count == 1 {
        Some(format!(
            "Not a complete total — 1 of {visible_count} receipts has no sure amount."
        ))
    } else {
        Some(format!(
            "Not a complete total — {missing_count} of {visible_count} receipts have no sure amount."
        ))
    }
}

/// Aggregated rollup for one calendar month inside `ReceiptsView`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MonthGroup {
    pub month: YearMonth,
    pub label: String,
    pub short_label: String,
    pub record_count: usize,
    /// Number of records in this month whose amount was omitted (`record.amount.is_none()`).
    pub missing_amount_count: usize,
    pub totals: Vec<CurrencyTotal>,
    /// Indices into `ReceiptsView::records` belonging to this month (newest first).
    pub record_indices: Vec<usize>,
    pub collapsed: bool,
}

impl MonthGroup {
    /// Formatted currency rollup for this month's header (e.g. `"$420.50 · €55.00"`, or `"—"`).
    pub fn totals_display(&self) -> String {
        format_currency_rollup(&self.totals)
    }
}

/// Aggregated merchant rollup across the visible filtered records.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MerchantRollup {
    pub merchant: String,
    pub merchant_key: String,
    pub record_count: usize,
    pub totals: Vec<CurrencyTotal>,
    pub latest_ms: i64,
}

/// One flat virtual-list item for Rune's Receipts & Records list renderer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReceiptsRow {
    MonthHeader {
        month: YearMonth,
        label: String,
        record_count: usize,
        totals_display: String,
        collapsed: bool,
    },
    Record {
        month: YearMonth,
        /// Index into `ReceiptsView::records`.
        record_index: usize,
        /// Index into the caller's `&[Summary]` slice.
        summary_index: usize,
    },
}

impl ReceiptsRow {
    /// Stable virtual-list key for Rune row caching.
    pub fn row_key(&self, summaries: &[Summary]) -> String {
        match self {
            Self::MonthHeader { month, .. } => format!("receipts-month:{}", month.iso()),
            Self::Record { summary_index, .. } => summaries
                .get(*summary_index)
                .map(|s| s.key.row_key())
                .unwrap_or_else(|| format!("receipts-record:{summary_index}")),
        }
    }
}

/// Per-session UI state for the `Receipts & Records` bucket view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReceiptsState {
    pub filter: ReceiptFilter,
    pub period: PeriodFilter,
    pub search_query: String,
    pub grouped_by_month: bool,
    pub collapsed_months: BTreeSet<YearMonth>,
    pub last_copied_key: Option<Key>,
    pub last_copied_until_ms: i64,
    pub rev: u64,
}

impl Default for ReceiptsState {
    fn default() -> Self {
        Self {
            filter: ReceiptFilter::All,
            period: PeriodFilter::AllTime,
            search_query: String::new(),
            grouped_by_month: true,
            collapsed_months: BTreeSet::new(),
            last_copied_key: None,
            last_copied_until_ms: 0,
            rev: 0,
        }
    }
}

impl ReceiptsState {
    pub fn set_filter(&mut self, filter: ReceiptFilter) {
        if self.filter != filter {
            self.filter = filter;
            self.rev = self.rev.wrapping_add(1);
        }
    }

    /// Resets `self.filter` back to `ReceiptFilter::All` if the currently selected category has
    /// zero matching records in `counts`.
    pub fn reconcile_filter(&mut self, counts: CategoryCounts) {
        let next = counts.effective_filter(self.filter);
        self.set_filter(next);
    }

    pub fn set_period(&mut self, period: PeriodFilter) {
        if self.period != period {
            self.period = period;
            self.rev = self.rev.wrapping_add(1);
        }
    }

    pub fn set_search_query(&mut self, query: impl Into<String>) {
        let next = query.into();
        if self.search_query != next {
            self.search_query = next;
            self.rev = self.rev.wrapping_add(1);
        }
    }

    pub fn toggle_month(&mut self, month: YearMonth) {
        if !self.collapsed_months.remove(&month) {
            self.collapsed_months.insert(month);
        }
        self.rev = self.rev.wrapping_add(1);
    }

    pub fn is_month_collapsed(&self, month: YearMonth) -> bool {
        self.collapsed_months.contains(&month)
    }

    pub fn mark_copied(&mut self, key: Key, now_ms: i64) {
        self.last_copied_key = Some(key);
        self.last_copied_until_ms = now_ms.saturating_add(COPY_FEEDBACK_MS);
        self.rev = self.rev.wrapping_add(1);
    }

    pub fn is_recently_copied(&self, key: &Key, now_ms: i64) -> bool {
        now_ms < self.last_copied_until_ms && self.last_copied_key.as_ref() == Some(key)
    }

    /// Applies a [`ReceiptsUiAction`] to local view state (callers still handle `ExportCsv` and
    /// copy toast notifications).
    pub fn apply(&mut self, action: &ReceiptsUiAction, now_ms: i64) {
        match action {
            ReceiptsUiAction::SetFilter(filter) => self.set_filter(*filter),
            ReceiptsUiAction::SetPeriod(period) => self.set_period(*period),
            ReceiptsUiAction::ToggleMonth(month) => self.toggle_month(*month),
            ReceiptsUiAction::CopyOrder(copy) => self.mark_copied(copy.thread_key.clone(), now_ms),
            ReceiptsUiAction::ExportCsv => {}
        }
    }
}

/// Complete derived view-model for the `Receipts & Records` bucket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReceiptsView {
    pub current_month: YearMonth,
    /// Active category filter after falling back to `ReceiptFilter::All` when the requested
    /// category has zero matching records.
    pub effective_filter: ReceiptFilter,
    /// Total records matching `period` + `search_query` (across all categories).
    pub total_records: usize,
    /// Per-category counts across `period` + `search_query` for the filter chip strip.
    pub category_counts: CategoryCounts,
    /// Count of records falling in `current_month` (matching active category/search filter).
    pub current_month_count: usize,
    /// Multi-currency rollup for `current_month` (matching active category/search filter).
    pub current_month_totals: Vec<CurrencyTotal>,
    /// Filtered records sorted newest first (ties broken deterministically by `Key`).
    pub records: Vec<ReceiptRecord>,
    /// Multi-currency rollup across `records`.
    pub totals: Vec<CurrencyTotal>,
    /// Calendar-month groups sorted newest month first.
    pub months: Vec<MonthGroup>,
    /// Top merchants across `records`, sorted by count desc then recency desc.
    pub top_merchants: Vec<MerchantRollup>,
}

impl ReceiptsView {
    /// Builds the Receipts & Records view-model from list summaries.
    pub fn build(summaries: &[Summary], state: &ReceiptsState, clock: &LocalClock) -> Self {
        let empty: HashMap<Key, ThreadTriage> = HashMap::new();
        Self::build_with_context(summaries, &empty, state, clock, &AmountContext::default())
    }

    /// Builds the Receipts & Records view-model enriched with any cached full `ThreadTriage`
    /// records (giving access to verbatim `ThreadSummary.facts`).
    pub fn build_with_details(
        summaries: &[Summary],
        details: &HashMap<Key, ThreadTriage>,
        state: &ReceiptsState,
        clock: &LocalClock,
    ) -> Self {
        Self::build_with_context(summaries, details, state, clock, &AmountContext::default())
    }

    /// Same as [`ReceiptsView::build_with_details`], reconciling each receipt's single decided
    /// amount against the exact row wording and trust context determined by `ctx`.
    pub fn build_with_context(
        summaries: &[Summary],
        details: &HashMap<Key, ThreadTriage>,
        state: &ReceiptsState,
        clock: &LocalClock,
        ctx: &AmountContext,
    ) -> Self {
        let current_month = YearMonth::from_ms(clock.now_ms, clock);
        let query = state.search_query.trim().to_ascii_lowercase();

        // Deduplicate by Key preserving first occurrence.
        let mut seen = HashSet::with_capacity(summaries.len());
        let mut extracted: Vec<ReceiptRecord> = Vec::with_capacity(summaries.len());
        for (idx, summary) in summaries.iter().enumerate() {
            if !seen.insert(&summary.key) {
                continue;
            }
            let detail = details.get(&summary.key);
            extracted.push(ReceiptRecord::from_summary_with_context(idx, summary, detail, clock, ctx));
        }

        // Deterministic sort: newest first, breaking ties by account + id.
        extracted.sort_by(|a, b| {
            b.date_ms
                .cmp(&a.date_ms)
                .then_with(|| a.key.account.cmp(&b.key.account))
                .then_with(|| a.key.id.cmp(&b.key.id))
        });

        // Pass 1: count categories across records matching search + active period so we can
        // resolve `effective_filter` (falling back to `All` when the chosen category is empty).
        let mut category_counts = CategoryCounts::default();
        for record in &extracted {
            if !matches_search(record, &query) {
                continue;
            }
            if !state.period.matches(record.month, current_month) {
                continue;
            }
            category_counts.bump(record.category);
        }
        let effective_filter = category_counts.effective_filter(state.filter);

        // Pass 2: collect filtered records and current-month summary using `effective_filter`.
        let mut filtered: Vec<ReceiptRecord> = Vec::new();
        let mut current_month_amounts: Vec<&MoneyAmount> = Vec::new();
        let mut current_month_count = 0usize;

        for record in &extracted {
            if !matches_search(record, &query) {
                continue;
            }
            if effective_filter.matches(record.category) && record.month == current_month {
                current_month_count += 1;
                if let Some(amt) = record.amount.as_ref() {
                    current_month_amounts.push(amt);
                }
            }
            if !state.period.matches(record.month, current_month) {
                continue;
            }
            if effective_filter.matches(record.category) {
                filtered.push(record.clone());
            }
        }

        let current_month_totals = rollup_currencies(current_month_amounts);
        let totals = rollup_currencies(filtered.iter().filter_map(|r| r.amount.as_ref()));

        // Group into calendar months (newest first).
        let mut by_month: BTreeMap<YearMonth, Vec<usize>> = BTreeMap::new();
        for (rec_idx, record) in filtered.iter().enumerate() {
            by_month.entry(record.month).or_default().push(rec_idx);
        }
        let months: Vec<MonthGroup> = by_month
            .into_iter()
            .rev()
            .map(|(month, record_indices)| {
                let month_totals = rollup_currencies(
                    record_indices
                        .iter()
                        .filter_map(|&idx| filtered[idx].amount.as_ref()),
                );
                let missing_amount_count = record_indices
                    .iter()
                    .filter(|&&idx| filtered[idx].amount.is_none())
                    .count();
                MonthGroup {
                    month,
                    label: month.label(),
                    short_label: month.short_label(),
                    record_count: record_indices.len(),
                    missing_amount_count,
                    totals: month_totals,
                    record_indices,
                    collapsed: state.is_month_collapsed(month),
                }
            })
            .collect();

        // Aggregate merchants across filtered records.
        let mut merchant_buckets: HashMap<String, Vec<&ReceiptRecord>> = HashMap::new();
        for record in &filtered {
            merchant_buckets
                .entry(record.merchant_key.clone())
                .or_default()
                .push(record);
        }
        let mut top_merchants: Vec<MerchantRollup> = merchant_buckets
            .into_iter()
            .map(|(merchant_key, recs)| {
                let latest = recs.iter().map(|r| r.date_ms).max().unwrap_or(0);
                let display = recs
                    .first()
                    .map(|r| r.merchant.clone())
                    .unwrap_or_else(|| merchant_key.clone());
                let m_totals = rollup_currencies(recs.iter().filter_map(|r| r.amount.as_ref()));
                MerchantRollup {
                    merchant: display,
                    merchant_key,
                    record_count: recs.len(),
                    totals: m_totals,
                    latest_ms: latest,
                }
            })
            .collect();
        top_merchants.sort_by(|a, b| {
            b.record_count
                .cmp(&a.record_count)
                .then_with(|| b.latest_ms.cmp(&a.latest_ms))
                .then_with(|| a.merchant_key.cmp(&b.merchant_key))
        });

        Self {
            current_month,
            effective_filter,
            total_records: category_counts.all,
            category_counts,
            current_month_count,
            current_month_totals,
            records: filtered,
            totals,
            months,
            top_merchants,
        }
    }

    /// Flattens the filtered records into virtual list rows (with collapsible month headings when
    /// `state.grouped_by_month` is enabled).
    pub fn visible_rows(&self, state: &ReceiptsState) -> Vec<ReceiptsRow> {
        if !state.grouped_by_month {
            return self
                .records
                .iter()
                .enumerate()
                .map(|(record_index, rec)| ReceiptsRow::Record {
                    month: rec.month,
                    record_index,
                    summary_index: rec.summary_index,
                })
                .collect();
        }

        let mut rows = Vec::with_capacity(self.months.len() + self.records.len());
        for group in &self.months {
            rows.push(ReceiptsRow::MonthHeader {
                month: group.month,
                label: group.label.clone(),
                record_count: group.record_count,
                totals_display: group.totals_display(),
                collapsed: group.collapsed,
            });
            if !group.collapsed {
                for &record_index in &group.record_indices {
                    let rec = &self.records[record_index];
                    rows.push(ReceiptsRow::Record {
                        month: group.month,
                        record_index,
                        summary_index: rec.summary_index,
                    });
                }
            }
        }
        rows
    }

    /// Looks up an extracted record by conversation `Key`.
    pub fn record_by_key(&self, key: &Key) -> Option<&ReceiptRecord> {
        self.records.iter().find(|r| &r.key == key)
    }

    /// Returns the quick copy-order-number action for a specific thread key, if available.
    pub fn copy_order_action(&self, key: &Key) -> Option<CopyOrderAction> {
        self.record_by_key(key).and_then(ReceiptRecord::copy_order_action)
    }

    /// Formatted multi-currency rollup across all filtered records (`"$1,248.40 · €189.00"` or `"—"`).
    pub fn totals_display(&self) -> String {
        format_currency_rollup(&self.totals)
    }

    /// Formatted multi-currency rollup for the current calendar month.
    pub fn current_month_totals_display(&self) -> String {
        format_currency_rollup(&self.current_month_totals)
    }

    /// Exports the currently filtered records to an RFC 4180 CSV payload.
    pub fn export_csv(&self, state: &ReceiptsState) -> CsvExport {
        build_csv(&self.records, self.effective_filter, state.period, self.current_month)
    }
}

fn matches_search(record: &ReceiptRecord, query_lower: &str) -> bool {
    if query_lower.is_empty() {
        return true;
    }
    record.merchant.to_ascii_lowercase().contains(query_lower)
        || record.subject.to_ascii_lowercase().contains(query_lower)
        || record
            .order_number
            .as_deref()
            .is_some_and(|code| code.to_ascii_lowercase().contains(query_lower))
        || record
            .sender_address
            .as_deref()
            .is_some_and(|addr| addr.to_ascii_lowercase().contains(query_lower))
        || record
            .amount
            .as_ref()
            .is_some_and(|amt| amt.currency.to_ascii_lowercase().contains(query_lower))
}

// -----------------------------------------------------------------------------
// RFC 4180 CSV Export Helpers
// -----------------------------------------------------------------------------

/// Pure-Rust CSV export payload ready for native `tx.save_file` or browser download.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CsvExport {
    pub suggested_filename: String,
    pub mime_type: &'static str,
    pub row_count: usize,
    pub content: String,
}

const CSV_HEADER: &str =
    "Date,Month,Merchant,Category,Amount,Currency,Refund,OrderNumber,DueDate,Subject,SenderAddress,Account,ThreadId";

/// Escapes one CSV cell per RFC 4180. When `neutralize_formula` is `true`, leading spreadsheet
/// formula triggers (`=`, `+`, `-`, `@`, `\t`, `\r`) are prefixed with `'` so untrusted email
/// subjects/merchants cannot execute formulas in Excel or Sheets.
pub fn csv_escape_field(value: &str, neutralize_formula: bool) -> String {
    let safe = if neutralize_formula
        && value
            .bytes()
            .next()
            .is_some_and(|b| matches!(b, b'=' | b'+' | b'-' | b'@' | b'\t' | b'\r'))
    {
        format!("'{value}")
    } else {
        value.to_owned()
    };

    if safe.contains([',', '"', '\n', '\r']) {
        let mut out = String::with_capacity(safe.len() + 2);
        out.push('"');
        for ch in safe.chars() {
            if ch == '"' {
                out.push('"');
            }
            out.push(ch);
        }
        out.push('"');
        out
    } else {
        safe
    }
}

/// Generates an RFC 4180 CSV export and suggested filename from a slice of extracted records.
pub fn build_csv(
    records: &[ReceiptRecord],
    filter: ReceiptFilter,
    period: PeriodFilter,
    current_month: YearMonth,
) -> CsvExport {
    let mut content = String::with_capacity(CSV_HEADER.len() + records.len() * 120 + 16);
    content.push_str(CSV_HEADER);
    content.push('\n');

    for rec in records {
        let (amount_str, currency_str) = match rec.amount.as_ref() {
            Some(amt) => (amt.format_decimal_plain(), amt.currency.as_str()),
            None => (String::new(), ""),
        };
        let refund_str = if rec.is_refund { "true" } else { "false" };
        let order_str = rec.order_number.as_deref().unwrap_or("");
        let due_str = rec.due_date_iso.as_deref().unwrap_or("");
        let addr_str = rec.sender_address.as_deref().unwrap_or("");

        let cols = [
            csv_escape_field(&rec.date_iso, false),
            csv_escape_field(&rec.month.iso(), false),
            csv_escape_field(&rec.merchant, true),
            csv_escape_field(rec.category.label(), false),
            csv_escape_field(&amount_str, false),
            csv_escape_field(currency_str, false),
            csv_escape_field(refund_str, false),
            csv_escape_field(order_str, true),
            csv_escape_field(due_str, false),
            csv_escape_field(&rec.subject, true),
            csv_escape_field(addr_str, true),
            csv_escape_field(&rec.key.account, true),
            csv_escape_field(&rec.key.id, true),
        ];
        content.push_str(&cols.join(","));
        content.push('\n');
    }

    let period_slug = period.filename_slug(current_month);
    let suggested_filename = if filter == ReceiptFilter::All {
        format!("aplos-receipts-{period_slug}.csv")
    } else {
        format!("aplos-receipts-{}-{period_slug}.csv", filter.slug())
    };

    CsvExport {
        suggested_filename,
        mime_type: "text/csv;charset=utf-8",
        row_count: records.len(),
        content,
    }
}

/// Builds `rune::FileDialogOptions` pre-configured for saving a [`CsvExport`] via `tx.save_file`.
pub fn csv_save_dialog_options(export: &CsvExport) -> FileDialogOptions {
    FileDialogOptions {
        title: "Export Receipts CSV".to_owned(),
        directory: None,
        file_name: Some(export.suggested_filename.clone()),
        filters: Vec::new(),
    }
    .filter("CSV", &["csv"])
}

// -----------------------------------------------------------------------------
// Rune UI Primitives (Calm, Understated Aplos Styling)
// -----------------------------------------------------------------------------

/// UI actions emitted by the Receipts & Records Rune primitives so Wave C can wire them into
/// `App` without tight coupling.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReceiptsUiAction {
    SetFilter(ReceiptFilter),
    SetPeriod(PeriodFilter),
    ToggleMonth(YearMonth),
    ExportCsv,
    CopyOrder(CopyOrderAction),
}

fn plural_records(count: usize) -> String {
    if count == 1 {
        "1 record".to_owned()
    } else {
        format!("{count} records")
    }
}

/// Renders the understated Receipts & Records summary header strip:
/// - Row 1: receipt glyph, active period / monthly count & tabular multi-currency rollup (plus
///   quiet current-month figure when viewing all dates), and an understated `Export CSV` button.
/// - Row 2: filter chips (`All`, `Invoices`, `Orders`, `Travel`, `Tax/Legal`) with live counts
///   and a subtle period toggle pill (`All dates` ↔ current month).
///
/// Uses opaque `theme::ink` and `theme::depth` tokens (no `backdrop_blur`) so it sits cleanly
/// inside the list tray without blooming over `scroll_edge_fade`.
pub fn summary_header_strip<S: 'static>(
    k: &Kit,
    state: &ReceiptsState,
    view: &ReceiptsView,
    on_action: impl Fn(&mut S, ReceiptsUiAction, &mut Tx) + Clone + 'static,
) -> El {
    let i = theme::ink(k.dark);
    let visible_count = view.records.len();
    let active_totals = view.totals_display();

    let scope_heading = match state.period {
        PeriodFilter::AllTime => "Receipts & Records".to_owned(),
        PeriodFilter::ThisMonth => view.current_month.label(),
        PeriodFilter::LastMonth => view.current_month.prev().label(),
        PeriodFilter::Month(m) => m.label(),
        PeriodFilter::Year(y) => format!("Receipts · {y}"),
    };

    // Row 1: quiet icon + title + tabular count & total + spacer + Export CSV button.
    let mut top = row()
        .key("receipts-header-top")
        .w_full()
        .gap(8.0)
        .center_y()
        .child(icon(&icons::RECEIPTS, 14.0).color(i.muted).a11y_hidden())
        .child(
            text(scope_heading.clone())
                .font(weight(ty::META, 600.0))
                .color(i.text)
                .truncate(),
        )
        .child(text("·").font(ty::META).color(i.faint).a11y_hidden())
        .child(
            text(plural_records(visible_count))
                .font(ty::META)
                .color(i.muted),
        );

    if !view.totals.is_empty() {
        top = top
            .child(text("·").font(ty::META).color(i.faint).a11y_hidden())
            .child(
                text(active_totals.clone())
                    .font(weight(ty::META, 600.0))
                    .color(i.text),
            );
    }

    // When showing all dates, quietly surface this month's rollup beside the overall summary.
    if state.period == PeriodFilter::AllTime && view.current_month_count > 0 {
        let month_blurb = if view.current_month_totals.is_empty() {
            format!(
                "{}: {}",
                view.current_month.short_month_name(),
                view.current_month_count
            )
        } else {
            format!(
                "{}: {} ({})",
                view.current_month.short_month_name(),
                view.current_month_totals_display(),
                view.current_month_count
            )
        };
        top = top.child(
            row()
                .key("receipts-header-month-pill")
                .h(20.0)
                .px(7.0)
                .center_y()
                .radius(theme::craft::KEYCAP)
                .fill(i.well)
                .border(1.0, i.rule)
                .child(text(month_blurb).font(CHIP_COUNT_FONT).color(i.muted)),
        );
    }

    top = top.child(el().key("receipts-header-spacer").grow(1.0).min_w(8.0).a11y_hidden());

    // Understated Export CSV button.
    let can_export = visible_count > 0;
    let export_cb = on_action.clone();
    let mut export_btn = row()
        .key("receipts-export-csv")
        .role("button")
        .label("Export CSV")
        .help(tooltip::unless_touch(if can_export {
            format!("Export {} as CSV", plural_records(visible_count))
        } else {
            "No matching records to export".to_owned()
        }))
        .h(24.0)
        .px(8.0)
        .gap(5.0)
        .center_y()
        .radius(theme::craft::KEYCAP)
        .fill(i.well)
        .border(1.0, i.rule)
        .focusable(can_export)
        .focus_ring(2.0, 1.0, i.accent)
        .disabled(!can_export)
        .hover_group()
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .child(
            icon(&EXPORT_CSV_ICON, 12.0)
                .color(if can_export { i.muted } else { i.faint })
                .group_color(if can_export { i.text } else { i.faint })
                .a11y_hidden(),
        )
        .child(
            text("Export CSV")
                .font(ty::META)
                .color(if can_export { i.muted } else { i.faint })
                .group_color(if can_export { i.text } else { i.faint })
                .a11y_hidden(),
        );
    if can_export {
        export_btn = export_btn
            .cursor(Cursor::Pointer)
            .on_press_tx(move |s: &mut S, tx: &mut Tx| export_cb(s, ReceiptsUiAction::ExportCsv, tx));
        export_btn = k.interactive(theme::craft::press(export_btn));
    } else {
        export_btn = export_btn.opacity(0.6);
    }
    top = top.child(export_btn);

    // Row 2: filter chips + quiet period toggle pill.
    let filter_cb = on_action.clone();
    let chips = filter_chips_row(k, view.effective_filter, view.category_counts, move |s: &mut S, f, tx| {
        filter_cb(s, ReceiptsUiAction::SetFilter(f), tx);
    });

    let next_period = match state.period {
        PeriodFilter::AllTime => PeriodFilter::ThisMonth,
        PeriodFilter::ThisMonth
        | PeriodFilter::LastMonth
        | PeriodFilter::Month(_)
        | PeriodFilter::Year(_) => PeriodFilter::AllTime,
    };
    let period_active = state.period != PeriodFilter::AllTime;
    let period_label = if period_active {
        format!("{} ×", state.period.label(view.current_month))
    } else {
        view.current_month.short_label()
    };
    let period_tip = if period_active {
        "Show all dates".to_owned()
    } else {
        format!("Filter to {}", view.current_month.label())
    };
    let period_cb = on_action;
    let mut period_pill = row()
        .key("receipts-period-toggle")
        .role("button")
        .label(period_tip.clone())
        .help(tooltip::unless_touch(period_tip))
        .h(24.0)
        .px(8.0)
        .center_y()
        .radius(theme::craft::CELL)
        .border(1.0, if period_active { i.chosen_edge } else { i.rule })
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_group()
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(Cursor::Pointer)
        .child(
            text(period_label)
                .font(CHIP_COUNT_FONT)
                .color(if period_active { i.text } else { i.muted })
                .group_color(i.text)
                .a11y_hidden(),
        )
        .on_press_tx(move |s: &mut S, tx: &mut Tx| {
            period_cb(s, ReceiptsUiAction::SetPeriod(next_period), tx);
        });
    period_pill = if period_active {
        period_pill.fill(i.selected)
    } else {
        period_pill.fill(i.well)
    };
    period_pill = k.interactive(theme::craft::press(period_pill));
    if period_active {
        period_pill = period_pill.hover(i.selected);
    }

    let bottom = row()
        .key("receipts-header-controls")
        .w_full()
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .child(chips)
        .child(el().key("receipts-controls-spacer").grow(1.0).min_w(4.0).a11y_hidden())
        .child(period_pill);

    let strip = col()
        .key("receipts-header-tray")
        .w_full()
        .py(8.0)
        .pl((f::text_x() - f::inset()).max(10.0))
        .pr(10.0)
        .gap(7.0)
        .radius(depth::row())
        .fill(i.tray)
        .border(1.0, i.rule)
        .child(top)
        .child(bottom);

    let region_label = format!(
        "{scope_heading}, {}, total {active_totals}",
        plural_records(visible_count)
    );

    row()
        .key("receipts-summary-header")
        .role("region")
        .label(region_label)
        .w_full()
        .px(f::inset())
        .pt(f::inset())
        .child(strip)
        .transition(Transition::none())
}

/// Renders the selectable filter chip row (`All`, `Invoices`, `Orders`, `Travel`, `Tax/Legal`)
/// using constant-weight typography so active state never shifts horizontal layout.
pub fn filter_chips_row<S: 'static>(
    k: &Kit,
    active: ReceiptFilter,
    counts: CategoryCounts,
    on_select: impl Fn(&mut S, ReceiptFilter, &mut Tx) + Clone + 'static,
) -> El {
    let i = theme::ink(k.dark);
    let active = counts.effective_filter(active);
    let mut strip = row()
        .key("receipts-filter-chips")
        .role("tablist")
        .focus_group()
        .label("Filter receipts by category")
        .gap(5.0)
        .center_y()
        .flex_wrap();

    for filter in counts.visible_filters() {
        let on = filter == active;
        let count = counts.for_filter(filter);
        let a11y_label = if count > 0 {
            format!("{} ({count})", filter.label())
        } else {
            filter.label().to_owned()
        };
        let cb = on_select.clone();

        let mut chip = row()
            .key(format!("receipts-chip-{}", filter.slug()))
            .role("tab")
            .label(a11y_label)
            .focus_selected(on)
            .h(24.0)
            .px(9.0)
            .gap(5.0)
            .center_y()
            .radius(theme::craft::CELL)
            .border(1.0, if on { i.chosen_edge } else { i.rule })
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_group()
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(Cursor::Pointer)
            .child(
                text(filter.label())
                    .font(CHIP_FONT)
                    .color(if on { i.text } else { i.muted })
                    .group_color(i.text)
                    .a11y_hidden(),
            )
            .on_press_tx(move |s: &mut S, tx: &mut Tx| cb(s, filter, tx));

        if count > 0 {
            chip = chip.child(
                text(count.to_string())
                    .font(CHIP_COUNT_FONT)
                    .color(if on { i.muted } else { i.faint })
                    .group_color(i.muted)
                    .a11y_hidden(),
            );
        }

        chip = if on {
            chip.fill(i.selected)
        } else {
            chip.fill(i.well)
        };
        chip = k.interactive(theme::craft::press(chip));
        if on {
            chip = chip.hover(i.selected);
        }

        strip = strip.child(chip);
    }

    strip
}

/// Extracts deduplicated thread `Summary` rows currently published by `mail.list()`.
pub fn summaries_from_mail(mail: &crate::mail::Mail) -> Vec<Summary> {
    mail.list()
        .published()
        .iter()
        .filter_map(|r| match r {
            inbox_api::Row::Thread(t) | inbox_api::Row::Member { row: t, .. } => Some(t.clone()),
            _ => None,
        })
        .collect()
}

/// The rows Receipts & Records shows, top to bottom: of the chosen tab, period and words, in the
/// months that stand open. The keys, the picks and what is done go over these and no others: a tab
/// and a folded month hide rows only as they are drawn.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Drawn {
    pub keys: Vec<Key>,
    set: std::collections::HashSet<Key>,
    /// Some of the list isn't shown.
    pub narrowed: bool,
}
impl Drawn {
    pub fn has(&self, key: &Key) -> bool {
        self.set.contains(key)
    }
}
/// The element key of a receipt's row.
pub fn receipt_row_key(key: &Key) -> String {
    format!("rec-{}", key.row_key())
}

/// Everything the kept Receipts & Records snapshot depends on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ReceiptsStamp {
    list_version: u64,
    list_lo: usize,
    list_published_len: usize,
    epoch: u64,
    band_scope: inbox_core::MailScope,
    triage_rev: u64,
    ai_row_summaries: bool,
    sorts_new_mail: bool,
    receipts_rev: u64,
    filter: ReceiptFilter,
    period: PeriodFilter,
    grouped_by_month: bool,
    search_query: String,
    collapsed_months: BTreeSet<YearMonth>,
    today: i64,
    offset_s: i32,
    zone: inbox_core::time::Zone,
    /// `LocalClock::offset_ms` reads the process-global timezone (`inbox_core::time::zone()`)
    /// only for `Zone::System`, so a fixed clock's month bucketing stays independent of
    /// unrelated system timezone updates. (Year-less due dates in `inbox_engine::ai::glance`
    /// read the shared timezone for every clock, but `ReceiptsStamp` leaves this `None` for
    /// `Zone::Fixed` so fixed-offset test clocks don't churn when `App::new` refreshes the
    /// system zone.)
    time_generation: Option<u64>,
}

impl ReceiptsStamp {
    fn of(mail: &crate::mail::Mail) -> Self {
        let clock = mail.clock();
        let r = &mail.receipts;
        Self {
            list_version: mail.list().version,
            list_lo: mail.list().lo(),
            list_published_len: mail.list().published().len(),
            epoch: mail.epoch(),
            band_scope: mail.band_scope().clone(),
            triage_rev: mail.ai.triage_rev,
            ai_row_summaries: mail.settings().ai_row_summaries,
            sorts_new_mail: mail.ai.sorts_new_mail(),
            receipts_rev: r.rev,
            filter: r.filter,
            period: r.period,
            grouped_by_month: r.grouped_by_month,
            search_query: r.search_query.clone(),
            collapsed_months: r.collapsed_months.clone(),
            today: clock.today(),
            offset_s: clock.offset_s,
            zone: clock.zone,
            time_generation: (clock.zone == inbox_core::time::Zone::System).then(inbox_core::time::generation),
        }
    }

    fn matches(&self, mail: &crate::mail::Mail) -> bool {
        let clock = mail.clock();
        let r = &mail.receipts;
        let time_gen = (clock.zone == inbox_core::time::Zone::System).then(inbox_core::time::generation);
        self.list_version == mail.list().version
            && self.list_lo == mail.list().lo()
            && self.list_published_len == mail.list().published().len()
            && self.epoch == mail.epoch()
            && self.triage_rev == mail.ai.triage_rev
            && self.ai_row_summaries == mail.settings().ai_row_summaries
            && self.sorts_new_mail == mail.ai.sorts_new_mail()
            && self.receipts_rev == r.rev
            && self.filter == r.filter
            && self.period == r.period
            && self.grouped_by_month == r.grouped_by_month
            && self.today == clock.today()
            && self.offset_s == clock.offset_s
            && self.zone == clock.zone
            && self.time_generation == time_gen
            && self.search_query == r.search_query
            && self.collapsed_months == r.collapsed_months
            && self.band_scope == *mail.band_scope()
    }
    fn hash_u64(&self) -> u64 {
        use std::hash::{Hash as _, Hasher as _};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.list_version.hash(&mut h);
        self.list_lo.hash(&mut h);
        self.list_published_len.hash(&mut h);
        self.epoch.hash(&mut h);
        self.band_scope.hash(&mut h);
        self.triage_rev.hash(&mut h);
        self.ai_row_summaries.hash(&mut h);
        self.sorts_new_mail.hash(&mut h);
        self.receipts_rev.hash(&mut h);
        self.filter.hash(&mut h);
        self.period.hash(&mut h);
        self.grouped_by_month.hash(&mut h);
        self.search_query.hash(&mut h);
        self.collapsed_months.hash(&mut h);
        self.today.hash(&mut h);
        self.offset_s.hash(&mut h);
        match self.zone {
            inbox_core::time::Zone::Fixed(s) => (0u8, s).hash(&mut h),
            inbox_core::time::Zone::System => (1u8, 0i32).hash(&mut h),
        }
        self.time_generation.hash(&mut h);
        h.finish()
    }
}

/// One flat row inside the virtualized Receipts & Records list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VirtualReceiptRow {
    /// Collapsible calendar-month band (`gap_above` adds `RECEIPTS_SECTION_GAP` above the 34pt
    /// band when preceded by an expanded month).
    Month { month_index: usize, gap_above: bool },
    /// One visible receipt row (`pos_in_set` is 1-based among visible receipts for ARIA).
    Record {
        month_index: usize,
        record_index: usize,
        summary_index: usize,
        pos_in_set: usize,
    },
}

/// Kept Receipts & Records derivation shared by the list, top tabs, Export dialog, filter
/// reconciliation, and cursor/selection helpers until an input in [`ReceiptsStamp`] changes.
#[derive(Clone, Debug, PartialEq)]
pub struct ReceiptsSnapshot {
    pub stamp_hash: u64,
    /// Structural fingerprint of `row_keys` (changes iff virtual row keys/order change).
    pub row_keys_hash: u64,
    pub summaries: Vec<Summary>,
    pub view: ReceiptsView,
    pub drawn: std::rc::Rc<Drawn>,
    /// Flat virtual rows (`Month` headers + visible `Record` rows) in display order.
    pub rows: Vec<VirtualReceiptRow>,
    /// Precomputed virtual-list element keys matching `rows` 1:1.
    pub row_keys: Vec<String>,
    /// Row indices in `rows` that are `VirtualReceiptRow::Month`, strictly increasing.
    pub month_rows: Vec<usize>,
    /// O(1) lookup from conversation `Key` to its index in `rows`.
    key_to_row: HashMap<Key, usize>,
}

impl ReceiptsSnapshot {
    /// Flat row index of a visible receipt `key` in `self.rows`.
    pub fn row_index_of(&self, key: &Key) -> Option<usize> {
        self.key_to_row.get(key).copied()
    }
}

fn build_amount_context(mail: &crate::mail::Mail) -> AmountContext {
    let mut own_addresses = HashSet::new();
    for acct in &mail.directory().accounts {
        if let Some(a) = acct.info.address.as_deref() {
            own_addresses.insert(a.trim().to_ascii_lowercase());
        }
        if !acct.info.owner.trim().is_empty() {
            own_addresses.insert(acct.info.owner.trim().to_ascii_lowercase());
        }
        for id in &acct.identities {
            own_addresses.insert(id.address.trim().to_ascii_lowercase());
        }
    }

    let mut unscreened_senders = HashSet::new();
    for group in mail.screened() {
        let addr = group.sender.trim().to_ascii_lowercase();
        if !addr.is_empty() {
            unscreened_senders.insert(addr);
        }
    }

    AmountContext {
        ai_row_summaries: mail.settings().ai_row_summaries,
        sorts_new_mail: mail.ai.sorts_new_mail(),
        own_addresses,
        unscreened_senders,
    }
}

fn build_receipts_snapshot(mail: &crate::mail::Mail, stamp_hash: u64) -> ReceiptsSnapshot {
    let summaries = summaries_from_mail(mail);
    let empty: HashMap<Key, ThreadTriage> = HashMap::new();
    let ctx = build_amount_context(mail);
    let view = ReceiptsView::build_with_context(&summaries, &empty, &mail.receipts, mail.clock(), &ctx);
    let chosen = &mail.receipts;

    let mut keys: Vec<Key> = Vec::new();
    let mut rows: Vec<VirtualReceiptRow> = Vec::with_capacity(view.months.len() + view.records.len());
    let mut row_keys: Vec<String> = Vec::with_capacity(view.months.len() + view.records.len());
    let mut month_rows: Vec<usize> = Vec::with_capacity(view.months.len());
    let mut key_to_row: HashMap<Key, usize> = HashMap::with_capacity(view.records.len());

    if chosen.grouped_by_month {
        let mut prev_expanded = false;
        let mut pos_in_set = 0usize;
        for (month_index, month) in view.months.iter().enumerate() {
            let row_idx = rows.len();
            month_rows.push(row_idx);
            rows.push(VirtualReceiptRow::Month {
                month_index,
                gap_above: month_index > 0 && prev_expanded,
            });
            row_keys.push(format!("receipts-month-row-{}", month.month.iso()));
            if !month.collapsed {
                for &record_index in &month.record_indices {
                    let summary_index = view.records[record_index].summary_index;
                    let Some(s) = summaries.get(summary_index) else {
                        continue;
                    };
                    pos_in_set += 1;
                    let rec_row_idx = rows.len();
                    key_to_row.insert(s.key.clone(), rec_row_idx);
                    keys.push(s.key.clone());
                    rows.push(VirtualReceiptRow::Record {
                        month_index,
                        record_index,
                        summary_index,
                        pos_in_set,
                    });
                    row_keys.push(receipt_row_key(&s.key));
                }
            }
            prev_expanded = !month.collapsed;
        }
    } else {
        let mut pos_in_set = 0usize;
        for (record_index, rec) in view.records.iter().enumerate() {
            let Some(s) = summaries.get(rec.summary_index) else {
                continue;
            };
            pos_in_set += 1;
            let rec_row_idx = rows.len();
            key_to_row.insert(s.key.clone(), rec_row_idx);
            keys.push(s.key.clone());
            rows.push(VirtualReceiptRow::Record {
                month_index: 0,
                record_index,
                summary_index: rec.summary_index,
                pos_in_set,
            });
            row_keys.push(receipt_row_key(&s.key));
        }
    }

    // Also where every row loaded so far fits: those of the pages to come may not.
    let narrowed = keys.len() < summaries.len()
        || chosen.filter != ReceiptFilter::All
        || chosen.period != PeriodFilter::AllTime
        || !chosen.search_query.trim().is_empty()
        || !chosen.collapsed_months.is_empty();
    let drawn = std::rc::Rc::new(Drawn {
        set: keys.iter().cloned().collect(),
        narrowed,
        keys,
    });
    let row_keys_hash = {
        use std::hash::{Hash as _, Hasher as _};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        row_keys.len().hash(&mut h);
        for k in &row_keys {
            k.hash(&mut h);
        }
        h.finish()
    };
    ReceiptsSnapshot {
        stamp_hash,
        row_keys_hash,
        summaries,
        view,
        drawn,
        rows,
        row_keys,
        month_rows,
        key_to_row,
    }
}

impl crate::mail::Mail {
    /// Kept Receipts & Records snapshot, rebuilt only when an input in [`ReceiptsStamp`] changes.
    /// In debug tests, every cache hit checks the kept snapshot against a fresh rebuild so any
    /// missed dependency is caught immediately by existing tests without slowing dev/headless runs.
    pub fn receipts_snapshot(&self) -> std::rc::Rc<ReceiptsSnapshot> {
        if let Some((at, snap)) = self.receipts_seen.borrow().as_ref()
            && at.matches(self)
        {
            #[cfg(all(test, debug_assertions))]
            {
                let g_before = inbox_core::time::generation();
                let fresh = build_receipts_snapshot(self, at.hash_u64());
                let zone_steady = at.time_generation.is_none_or(|g| g == g_before)
                    && inbox_core::time::generation() == g_before;
                if zone_steady {
                    debug_assert_eq!(
                        snap.as_ref(),
                        &fresh,
                        "kept ReceiptsSnapshot drifted from fresh rebuild"
                    );
                }
            }
            return snap.clone();
        }
        let stamp = ReceiptsStamp::of(self);
        let snap = std::rc::Rc::new(build_receipts_snapshot(self, stamp.hash_u64()));
        *self.receipts_seen.borrow_mut() = Some((stamp, snap.clone()));
        snap
    }

    /// `Drawn`, while Receipts & Records is the list on screen.
    pub fn receipts_drawn(&self) -> Option<std::rc::Rc<Drawn>> {
        if self.finder().is_some() || !is_records_scope(self.band_scope()) {
            return None;
        }
        Some(self.receipts_snapshot().drawn.clone())
    }

    /// The virtualized Receipts & Records row indices currently in sight.
    pub fn receipts_visible(&self) -> std::ops::Range<usize> {
        self.receipts_visible.clone()
    }

    /// Records the virtualized Receipts & Records row indices currently in sight.
    pub fn set_receipts_visible(&mut self, range: std::ops::Range<usize>) {
        self.receipts_visible = range;
        if self.list.has_unpublished()
            && self.list.published_end() < self.receipts_visible.end + super::PUBLISH_AHEAD
        {
            self.evict_and_publish();
        }
        if self.missing().is_some() && !self.list_retry_blocked() {
            self.want_more = true;
        }
    }

    /// A tab, a period, a search, grouping, or a month fold: preserve or remap `receipts_visible`
    /// onto the new virtual rows when the stack stays the same (never flashing Month 0 over deeper
    /// months or leaving stale indices after a narrow search), and drop any hidden picks.
    pub fn receipts_show(&mut self, change: impl FnOnce(&mut ReceiptsState)) {
        let was_active = is_records_scope(self.band_scope()) && self.finder().is_none() && !self.list().is_empty();
        let old_filter = self.receipts.filter;
        let old_period = self.receipts.period;
        let old_grouped = self.receipts.grouped_by_month;
        let old_search = self.receipts.search_query.clone();
        let old_collapsed = self.receipts.collapsed_months.clone();
        let old_vis = self.receipts_visible.clone();
        let old_anchor = if was_active && !old_vis.is_empty() {
            let old_snap = self.receipts_snapshot();
            let eff = old_snap.view.effective_filter;
            let anchor = old_snap
                .rows
                .get(old_vis.start.min(old_snap.rows.len().saturating_sub(1)))
                .and_then(|row| match *row {
                    VirtualReceiptRow::Month { month_index, .. } => {
                        old_snap.view.months.get(month_index).map(|m| (None, m.month))
                    }
                    VirtualReceiptRow::Record { month_index, summary_index, .. } => {
                        let key = old_snap.summaries.get(summary_index).map(|s| s.key.clone());
                        old_snap.view.months.get(month_index).map(|m| (key, m.month))
                    }
                });
            Some((eff, anchor))
        } else {
            None
        };

        change(&mut self.receipts);

        let changed = old_filter != self.receipts.filter
            || old_period != self.receipts.period
            || old_grouped != self.receipts.grouped_by_month
            || old_search != self.receipts.search_query
            || old_collapsed != self.receipts.collapsed_months;
        if changed {
            if was_active {
                let new_snap = self.receipts_snapshot();
                let new_len = new_snap.rows.len();
                if new_len == 0 {
                    self.receipts_visible = 0..0;
                } else if let Some((old_eff, anchor)) = old_anchor
                    && (new_snap.view.effective_filter, self.receipts.period) == (old_eff, old_period)
                {
                    let new_start = anchor
                        .as_ref()
                        .and_then(|(k, _)| k.as_ref().and_then(|key| new_snap.row_index_of(key)))
                        .or_else(|| {
                            let (_, ym) = anchor.as_ref()?;
                            new_snap.month_rows.iter().copied().find(|&row_i| {
                                matches!(
                                    new_snap.rows.get(row_i),
                                    Some(VirtualReceiptRow::Month { month_index, .. })
                                        if new_snap.view.months.get(*month_index).is_some_and(|m| m.month == *ym)
                                )
                            })
                        })
                        .unwrap_or_else(|| if old_vis.start < new_len { old_vis.start } else { 0 });
                    let span = old_vis.len().max(1);
                    let new_end = (new_start + span).min(new_len);
                    self.receipts_visible = new_start..new_end;
                } else {
                    self.receipts_visible = 0..0;
                }
            } else {
                self.receipts_visible = 0..0;
            }
        }
        self.picks_as_drawn();
    }

    /// Toggles a calendar month's collapsed state. If collapsing hid the active cursor, rests the
    /// cursor (unshown, without scrolling) on the nearest surviving receipt adjacent to the folded
    /// month so `App::rest_cursor` does not jump the viewport back to row 0.
    pub(super) fn receipts_toggle_month(&mut self, month: YearMonth) {
        self.receipts_show(|r| r.toggle_month(month));
        if !is_records_scope(self.band_scope()) || self.finder().is_some() {
            return;
        }
        let cursor_hidden = matches!(
            &self.selection,
            crate::mail::Selection::Cursor(crate::mail::Item::Thread(k))
                if !self.receipts_snapshot().drawn.has(k)
        );
        if !cursor_hidden {
            return;
        }
        let snap = self.receipts_snapshot();
        let m_row = snap.month_rows.iter().copied().find(|&row_i| {
            matches!(
                snap.rows.get(row_i),
                Some(VirtualReceiptRow::Month { month_index, .. })
                    if snap.view.months.get(*month_index).is_some_and(|m| m.month == month)
            )
        });
        let record_key = |row_i: usize| match snap.rows.get(row_i) {
            Some(VirtualReceiptRow::Record { summary_index, .. }) => {
                snap.summaries.get(*summary_index).map(|s| s.key.clone())
            }
            _ => None,
        };
        let neighbor = m_row.and_then(|at| {
            (at + 1..snap.rows.len())
                .find_map(record_key)
                .or_else(|| (0..at).rev().find_map(record_key))
        });
        self.gap = None;
        if let Some(key) = neighbor {
            self.selection = crate::mail::Selection::Cursor(crate::mail::Item::Thread(key));
            self.cursor_unshown();
        } else {
            self.selection = crate::mail::Selection::Empty;
            self.cursor_unshown();
        }
    }

    /// The row a cursor's key (`item_key`) is drawn as in Receipts.
    pub fn receipt_row(&self, key: &str) -> Option<String> {
        self.receipts_drawn()?.keys.iter().find(|k| crate::mail::key_str(k) == key).map(receipt_row_key)
    }
}

/// Renders a quiet collapsible calendar-month group heading showing month name, record count, and
/// right-aligned tabular currency rollup, aligned to the text-only ledger edge (`avatars = false`).
pub fn month_group_header<S: 'static>(
    k: &Kit,
    group: &MonthGroup,
    on_toggle: impl Fn(&mut S, YearMonth, &mut Tx) + 'static,
) -> El {
    month_group_header_row(k, group, false, on_toggle)
}

/// Renders a calendar-month group heading with list rhythm spacing (`first = true` trims the top
/// margin so the first month sits cleanly at the top of the email tray card).
pub fn month_group_header_row<S: 'static>(
    k: &Kit,
    group: &MonthGroup,
    first: bool,
    on_toggle: impl Fn(&mut S, YearMonth, &mut Tx) + 'static,
) -> El {
    month_group_header_row_with_export(k, group, first, on_toggle, None::<fn(&mut S, &mut Tx)>)
}

/// Renders the `28pt` collapsible calendar-month group header strip (chevron, month name, record
/// count, right-aligned tabular currency rollup, and optional inline `Export` button) without outer
/// list-rhythm padding, with keyboard focus and screen-reader semantics enabled.
pub fn month_group_header_strip_with_export<S: 'static>(
    k: &Kit,
    group: &MonthGroup,
    on_toggle: impl Fn(&mut S, YearMonth, &mut Tx) + 'static,
    on_export: Option<impl Fn(&mut S, &mut Tx) + 'static>,
) -> El {
    month_group_header_strip_inner(k, group, on_toggle, on_export, false, true, false)
}

/// Passive, `a11y_hidden`, non-focusable copy of [`month_group_header_strip_with_export`] used for
/// the in-flow virtual month row positioned behind the sticky month overlay so keyboard focus,
/// focus rings, and screen-reader semantics live solely on the top-painted sticky overlay.
pub fn month_group_header_strip_in_flow_spacer<S: 'static>(
    k: &Kit,
    group: &MonthGroup,
    loading: bool,
    on_toggle: impl Fn(&mut S, YearMonth, &mut Tx) + 'static,
    on_export: Option<impl Fn(&mut S, &mut Tx) + 'static>,
) -> El {
    month_group_header_strip_inner(k, group, on_toggle, on_export, false, false, loading)
}

/// Sticky-overlay copy of [`month_group_header_strip_with_export`] (`held-rec-*` element keys).
/// When `accessible` is true (pinned month and visible months below it), this strip owns keyboard
/// focus, visible focus rings, and screen-reader roles/labels; when false (a predecessor month
/// being pushed off above the viewport), it stays non-focusable and `a11y_hidden`.
pub fn month_group_header_strip_overlay<S: 'static>(
    k: &Kit,
    group: &MonthGroup,
    accessible: bool,
    loading: bool,
    on_toggle: impl Fn(&mut S, YearMonth, &mut Tx) + 'static,
    on_export: Option<impl Fn(&mut S, &mut Tx) + 'static>,
) -> El {
    month_group_header_strip_inner(k, group, on_toggle, on_export, true, accessible, loading)
}

fn month_group_header_strip_inner<S: 'static>(
    k: &Kit,
    group: &MonthGroup,
    on_toggle: impl Fn(&mut S, YearMonth, &mut Tx) + 'static,
    on_export: Option<impl Fn(&mut S, &mut Tx) + 'static>,
    overlay: bool,
    accessible: bool,
    loading: bool,
) -> El {
    let i = theme::ink(k.dark);
    let month = group.month;
    let chevron = if group.collapsed {
        &glyphs::CARET_RIGHT
    } else {
        &glyphs::CHEVRON_DOWN
    };
    let totals = group.totals_display();
    let missing_words = without_amount_label(group.missing_amount_count);
    let mut label_parts = vec![group.label.clone(), plural_records(group.record_count)];
    if !group.totals.is_empty() {
        label_parts.push(if loading {
            totals.clone()
        } else if missing_words.is_some() {
            format!("partial total {totals}")
        } else {
            format!("total {totals}")
        });
    }
    if let Some(ref mw) = missing_words {
        label_parts.push(mw.clone());
    }
    if loading {
        label_parts.push("still loading".to_owned());
    }
    let label = label_parts.join(", ");
    let lead_x = crate::parts::rows::heading_x(false);
    let trail_x = f::end().max(16.0);
    let has_export = on_export.is_some();

    let head_key = if overlay {
        format!("held-rec-head-{}", month.iso())
    } else {
        format!("receipts-month-head-{}", month.iso())
    };
    let mut header = row().key(head_key);
    if accessible {
        header = header.role("button").label(label).expanded(!group.collapsed);
    } else {
        header = header.a11y_hidden();
    }
    header = if has_export {
        header.grow(1.0).min_w(0.0)
    } else {
        header.w_full()
    };
    header = header
        .h(28.0)
        .pl(lead_x)
        .pr(if has_export { 6.0 } else { trail_x })
        .gap(6.0)
        .center_y()
        .radius(depth::row());
    if accessible {
        header = header.focusable(true).focus_ring(2.0, 1.0, i.accent);
    }
    header = header
        .hover_group()
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(Cursor::Pointer)
        .child(
            icon(chevron, 10.0)
                .color(i.faint)
                .group_color(i.muted)
                .a11y_hidden(),
        )
        .child(
            text(group.label.clone())
                .font(TextStyle::new(12.5, 600.0).lh(16.0))
                .color(i.muted)
                .group_color(i.text)
                .a11y_hidden(),
        )
        .child(
            text(group.record_count.to_string())
                .font(CHIP_COUNT_FONT)
                .color(i.faint)
                .a11y_hidden(),
        )
        .child(el().grow(1.0).min_w(8.0).a11y_hidden());

    let wide = |words: &str, font: TextStyle| rune::text::measure(words, &[], font, None).0.ceil();
    let total_font = TextStyle::new(12.0, 520.0).lh(16.0).features("'tnum' 1");
    let loading_w = if loading { wide("· Loading…", CHIP_COUNT_FONT) + 6.0 } else { 0.0 };
    // What the month name, count, loading note and Export button leave of the list.
    let avail = rune::memo::layout_size("list-frame").map_or(f32::MAX, |[w, _]| {
        let name = wide(&group.label, TextStyle::new(12.5, 600.0)) + wide(&group.record_count.to_string(), CHIP_COUNT_FONT);
        let export = if has_export { 6.0 + 4.0 + 5.0 + 4.0 + 8.0 + 11.0 + 4.0 + wide("Export", CHIP_COUNT_FONT) + 8.0 } else { 0.0 };
        w - lead_x - 10.0 - name - 8.0 - 4.0 * 6.0 - export - loading_w - trail_x
    });

    // Never show a partial total without "partial", and never strand a leading "·" without a total.
    let (totals_shown, missing_shown): (String, Option<String>) = if !group.totals.is_empty() {
        match missing_words.as_ref() {
            Some(mw) => {
                let full_note = format!("· partial ({mw})");
                let full_w = wide(&full_note, CHIP_COUNT_FONT) + 6.0;
                let full_totals = currency_rollup_in(&group.totals, avail - full_w, |words| wide(words, total_font));
                if !full_totals.is_empty() {
                    (full_totals, Some(full_note))
                } else {
                    let short_note = "· partial".to_owned();
                    let short_w = wide(&short_note, CHIP_COUNT_FONT) + 6.0;
                    let short_totals = currency_rollup_in(&group.totals, avail - short_w, |words| wide(words, total_font));
                    if !short_totals.is_empty() {
                        (short_totals, Some(short_note))
                    } else {
                        (String::new(), None)
                    }
                }
            }
            None => (
                currency_rollup_in(&group.totals, avail, |words| wide(words, total_font)),
                None,
            ),
        }
    } else {
        let note = missing_words.filter(|mw| wide(mw, CHIP_COUNT_FONT) <= avail);
        (String::new(), note)
    };

    if !totals_shown.is_empty() {
        header = header.child(
            text(totals_shown.clone())
                .font(total_font)
                .color(i.faint)
                .group_color(i.muted)
                .a11y_hidden(),
        );
    }
    if let Some(ref missing_text) = missing_shown {
        header = header.child(
            text(missing_text.clone())
                .font(CHIP_COUNT_FONT)
                .color(i.faint)
                .a11y_hidden(),
        );
    }
    if loading {
        let sep = !totals_shown.is_empty() || missing_shown.is_some();
        header = header.child(
            text(if sep { "· Loading…" } else { "Loading…" })
                .font(CHIP_COUNT_FONT)
                .color(i.faint)
                .a11y_hidden(),
        );
    }

    header = header.on_press_tx(move |s: &mut S, tx: &mut Tx| on_toggle(s, month, tx));

    if let Some(export_cb) = on_export {
        let mut export_el = row()
            .key(if overlay { "held-rec-export-btn" } else { "receipts-inline-export-btn" })
            .help(tooltip::unless_touch("Export receipts & spend summary".to_owned()))
            .h(28.0)
            .px(8.0)
            .gap(4.0)
            .center_y()
            .radius(6.0)
            .fill(i.chip)
            .hover_group()
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(Cursor::Pointer)
            .child(icon(&EXPORT_CSV_ICON, 11.0).color(i.muted).group_color(i.text).a11y_hidden())
            .child(text("Export").font(CHIP_COUNT_FONT).color(i.muted).group_color(i.text).a11y_hidden())
            .on_press_tx(move |s: &mut S, tx: &mut Tx| export_cb(s, tx));
        if accessible {
            export_el = export_el
                .role("button")
                .label("Export receipts and spend summary")
                .focusable(true)
                .focus_ring(2.0, 1.0, i.accent);
        } else {
            export_el = export_el.a11y_hidden();
        }
        let export_btn = k.interactive(theme::craft::press(export_el));
        row()
            .key(if overlay {
                format!("held-rec-strip-{}", month.iso())
            } else {
                format!("receipts-month-strip-{}", month.iso())
            })
            .w_full()
            .h(28.0)
            .pr(trail_x)
            .center_y()
            .gap(4.0)
            .child(k.interactive(header))
            .child(el().w(1.0).h(12.0).mx(2.0).fill(i.rule).a11y_hidden())
            .child(export_btn)
    } else {
        k.interactive(header)
    }
}

/// Renders a calendar-month group heading with an optional inline `Export` button on the right
/// (used on the first month heading so the top bar stays 100% pure category tabs + Compose/Ask).
pub fn month_group_header_row_with_export<S: 'static>(
    k: &Kit,
    group: &MonthGroup,
    first: bool,
    on_toggle: impl Fn(&mut S, YearMonth, &mut Tx) + 'static,
    on_export: Option<impl Fn(&mut S, &mut Tx) + 'static>,
) -> El {
    let top_air = if first { 4.0 } else { 18.0 };
    let strip = month_group_header_strip_with_export(k, group, on_toggle, on_export);

    col()
        .key(format!("receipts-month-wrap-{}", group.month.iso()))
        .w_full()
        .pt(top_air)
        .pb(2.0)
        .child(strip)
        .transition(Transition::none())
}

/// Builds the raised `Export receipts` modal panel for Receipts & Records:
/// - Multi-currency spend rollup for the dates chosen
/// - Date-range segmented control (`All dates`, current month, previous month, current year)
/// - Category scope filter chips (`All`, `Invoices`, `Orders`, `Travel`, `Tax/Legal`)
/// - Per-month spend breakdown rows
/// - Cancel + `Export N records` primary action
pub fn export_modal_panel<S: 'static>(
    k: &Kit,
    state: &ReceiptsState,
    view: &ReceiptsView,
    loading: bool,
    on_action: impl Fn(&mut S, ReceiptsUiAction, &mut Tx) + Clone + 'static,
    on_close: impl Fn(&mut S, &mut Tx) + Clone + 'static,
) -> El {
    export_modal_panel_with_load(k, state, view, loading, false, on_action, on_close, |_, _| {})
}

fn export_modal_panel_with_load<S: 'static>(
    k: &Kit,
    state: &ReceiptsState,
    view: &ReceiptsView,
    loading: bool,
    failed: bool,
    on_action: impl Fn(&mut S, ReceiptsUiAction, &mut Tx) + Clone + 'static,
    on_close: impl Fn(&mut S, &mut Tx) + Clone + 'static,
    on_retry: impl Fn(&mut S, &mut Tx) + Clone + 'static,
) -> El {
    let i = theme::ink(k.dark);
    let visible_count = view.records.len();
    let active_totals = view.totals_display();
    let period_label = state.period.label(view.current_month);

    // Header
    let close_head = on_close.clone();
    let close_btn = k.interactive(
        row()
            .key("receipts-export-close")
            .role("button")
            .label("Close")
            .help("Close")
            .shortcut_hint("Esc")
            .size(30.0, 30.0)
            .mr(-6.0)
            .center()
            .radius(8.0)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_group()
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(Cursor::Pointer)
            .child(icon(&icons::CLOSE, 15.0).color(i.muted).group_color(i.text).a11y_hidden())
            .on_press_tx(move |s: &mut S, tx: &mut Tx| close_head(s, tx)),
    );
    let head = row()
        .key("receipts-export-head")
        .w_full()
        .h(52.0)
        .px(20.0)
        .center_y()
        .justify_between()
        .child(
            text("Export receipts")
                .key("receipts-export-title")
                .font(weight(ty::ROW, 620.0).lh(20.0))
                .color(i.text),
        )
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(close_btn),
        );

    // Spend summary well
    let missing_total = view.records.iter().filter(|r| r.amount.is_none()).count();
    let incomplete_note = export_incomplete_sum_note(visible_count, missing_total);
    let spend_meta = if loading {
        format!("{period_label} · {} · Loading…", plural_records(visible_count))
    } else {
        format!("{period_label} · {}", plural_records(visible_count))
    };
    let mut spend_col = col()
        .gap(3.0)
        .child(
            text(spend_meta)
                .font(ty::META)
                .color(i.muted),
        )
        .child(
            text(active_totals)
                .font(TextStyle::new(16.0, 620.0).lh(22.0).features("'tnum' 1"))
                .color(i.text),
        );
    if let Some(note) = incomplete_note {
        spend_col = spend_col.child(
            text(note)
                .key("receipts-export-incomplete-note")
                .font(ty::META)
                .color(i.muted),
        );
    }
    let spend_well = row()
        .key("receipts-export-spend-well")
        .role("status")
        .w_full()
        .px(14.0)
        .py(12.0)
        .gap(12.0)
        .items_end()
        .justify_between()
        .radius(8.0)
        .fill(i.well)
        .border(1.0, i.well_edge)
        .child(spend_col);

    // Period segmented control
    let periods = [
        (PeriodFilter::AllTime, "All dates".to_owned()),
        (PeriodFilter::ThisMonth, view.current_month.short_label()),
        (PeriodFilter::LastMonth, view.current_month.prev().short_label()),
        (PeriodFilter::Year(view.current_month.year), view.current_month.year.to_string()),
    ];
    let mut seg = row()
        .key("receipts-export-period-seg")
        .role("radiogroup")
        .label("Date range")
        .w_full()
        .px(3.0)
        .py(3.0)
        .gap(3.0)
        .radius(8.0)
        .fill(i.well)
        .border(1.0, i.well_edge);
    for (p, label) in periods {
        let on = state.period == p;
        let cb = on_action.clone();
        let mut cell = row()
            .key(format!("receipts-period-{}", p.filename_slug(view.current_month)))
            .role("radio")
            .label(label.clone())
            .focus_selected(on)
            .grow(1.0)
            .h(26.0)
            .center()
            .radius(6.0)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_group()
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(Cursor::Pointer)
            .child(
                text(label)
                    .font(if on { weight(ty::META, 600.0) } else { ty::META })
                    .color(if on { i.text } else { i.muted })
                    .group_color(i.text)
                    .a11y_hidden(),
            )
            .on_press_tx(move |s: &mut S, tx: &mut Tx| cb(s, ReceiptsUiAction::SetPeriod(p), tx));
        cell = if on {
            k.interactive_with(cell.fill(i.chosen).border(1.0, i.chosen_edge), rune::Color::TRANSPARENT, i.pressed)
        } else {
            k.interactive(cell)
        };
        seg = seg.child(cell);
    }

    // Category chips
    let filter_cb = on_action.clone();
    let cats = filter_chips_row(k, view.effective_filter, view.category_counts, move |s: &mut S, f, tx| {
        filter_cb(s, ReceiptsUiAction::SetFilter(f), tx);
    });

    // Monthly breakdown (up to 4 months)
    let mut breakdown = col().key("receipts-export-months").w_full();
    for (idx, m) in view.months.iter().take(4).enumerate() {
        if idx > 0 {
            breakdown = breakdown.child(el().h(1.0).w_full().fill(i.rule).a11y_hidden());
        }
        let month_sum = if m.missing_amount_count > 0 {
            if m.totals.is_empty() {
                format!("{} without an amount", m.missing_amount_count)
            } else {
                format!("{} · partial ({} without)", m.totals_display(), m.missing_amount_count)
            }
        } else {
            m.totals_display()
        };
        let r = row()
            .key(format!("receipts-export-m-{}", m.month.iso()))
            .w_full()
            .h(30.0)
            .center_y()
            .justify_between()
            .child(
                row()
                    .gap(6.0)
                    .center_y()
                    .child(text(m.label.clone()).font(ty::META).color(i.muted))
                    .child(text(m.record_count.to_string()).font(ty::META).color(i.faint)),
            )
            .child(
                text(month_sum)
                    .font(weight(ty::META, 520.0))
                    .color(if m.totals.is_empty() { i.muted } else { i.text }),
            );
        breakdown = breakdown.child(r);
    }

    let mut body = col()
        .key("receipts-export-body")
        .w_full()
        .px(20.0)
        .py(16.0)
        .gap(14.0)
        .child(spend_well)
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(text("Date range").font(ty::META).color(i.faint))
                .child(seg),
        )
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(text("Category").font(ty::META).color(i.faint))
                .child(cats),
        );
    if !view.months.is_empty() {
        body = body.child(
            col()
                .w_full()
                .gap(4.0)
                .child(text("By month").font(ty::META).color(i.faint))
                .child(breakdown),
        );
    }

    // Footer
    let close_cancel = on_close.clone();
    let cancel_btn = k.interactive(theme::craft::press(
        row()
            .key("receipts-export-cancel")
            .role("button")
            .label("Cancel")
            .h(30.0)
            .px(12.0)
            .center()
            .radius(7.0)
            .border(1.0, i.rule)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_group()
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(Cursor::Pointer)
            .child(text("Cancel").font(ty::META).color(i.muted).group_color(i.text).a11y_hidden())
            .on_press_tx(move |s: &mut S, tx: &mut Tx| close_cancel(s, tx)),
    ));

    let can_export = visible_count > 0 && !loading && !failed;
    let export_cb = on_action;
    let cta_label = if loading {
        "Loading…".to_owned()
    } else if can_export {
        format!("Export {}", plural_records(visible_count))
    } else {
        "Export".to_owned()
    };
    let mut export_btn = row()
        .key("receipts-export-confirm")
        .role("button")
        .label(cta_label.clone())
        .h(30.0)
        .px(14.0)
        .gap(6.0)
        .center_y()
        .radius(7.0)
        .fill(i.primary)
        .border(1.0, i.primary_edge)
        .focusable(can_export)
        .focus_ring(2.0, 1.0, i.accent)
        .disabled(!can_export)
        .child(icon(&EXPORT_CSV_ICON, 13.0).color(i.on_primary).a11y_hidden())
        .child(text(cta_label).font(weight(ty::META, 560.0)).color(i.on_primary).a11y_hidden());
    if can_export {
        export_btn = k.interactive_with(
            theme::craft::press(export_btn.cursor(Cursor::Pointer).on_press_tx(move |s: &mut S, tx: &mut Tx| {
                export_cb(s, ReceiptsUiAction::ExportCsv, tx);
            })),
            rune::Color::TRANSPARENT,
            i.pressed,
        );
    } else {
        export_btn = export_btn.opacity(0.45);
    }

    let foot_note = if failed {
        "Some receipts couldn't be loaded."
    } else if loading {
        "Loading remaining receipts…"
    } else if cfg!(target_os = "macos") {
        "Opens in Numbers or Excel"
    } else {
        "Opens in Excel"
    };
    let retry_btn = failed.then(|| {
        let retry_cb = on_retry;
        k.interactive(theme::craft::press(
            row()
                .key("receipts-export-retry")
                .role("button")
                .label("Try again")
                .h(26.0)
                .px(10.0)
                .center()
                .radius(6.0)
                .border(1.0, i.rule)
                .focusable(true)
                .focus_ring(2.0, 1.0, i.accent)
                .hover_group()
                .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                .cursor(Cursor::Pointer)
                .child(text("Try again").font(ty::META).color(i.text).a11y_hidden())
                .on_press_tx(move |s: &mut S, tx: &mut Tx| retry_cb(s, tx)),
        ))
    });
    let foot_left = row()
        .gap(8.0)
        .center_y()
        .min_w(0.0)
        .shrink()
        .child(
            text(foot_note)
                .font(ty::META)
                .color(if failed { i.text } else { i.muted })
                .role("status")
                .label(foot_note)
                .truncate()
                .min_w(0.0)
                .shrink(),
        )
        .children(retry_btn);
    let foot = row()
        .key("receipts-export-foot")
        .w_full()
        .px(20.0)
        .py(12.0)
        .center_y()
        .justify_between()
        .gap(10.0)
        .child(foot_left)
        .child(row().gap(8.0).center_y().child(cancel_btn).child(export_btn));

    col()
        .key("receipts-export-dialog")
        .role("dialog")
        .label("Export receipts")
        .w_full()
        .max_w(460.0)
        .radius(depth::SHEET)
        .fill(i.raised)
        .border(1.0, i.edge)
        .clip_rounded(depth::SHEET)
        .transition(Transition::none())
        .instant_changes()
        .child(head)
        .child(el().h(1.0).w_full().fill(i.rule).a11y_hidden())
        .child(body)
        .child(el().h(1.0).w_full().fill(i.rule).a11y_hidden())
        .child(foot)
}

/// Mounts the Receipts & Records `Export receipts` modal in `layer` while
/// `Overlay::ReceiptsExport` is active.
pub fn export_dialog(s: &crate::app::App, k: &Kit, height: f32, layer: &mut Vec<El>) {
    use crate::host::Host as _;
    if *s.mail.overlay() != crate::mail::Overlay::ReceiptsExport {
        return;
    }
    let snap = s.mail.receipts_snapshot();
    let loading = s.mail.receipts_loading();
    let failed = s.mail.receipts_load_failed();
    let panel = export_modal_panel_with_load::<crate::app::App>(
        k,
        &s.mail.receipts,
        &snap.view,
        loading,
        failed,
        |s: &mut crate::app::App, action: ReceiptsUiAction, tx: &mut Tx| {
            let now_ms = inbox_core::time::now_ms();
            match action {
                ReceiptsUiAction::ExportCsv => {
                    if s.mail.receipts_loading() || s.mail.receipts_load_failed() {
                        return;
                    }
                    let snap = s.mail.receipts_snapshot();
                    let export = snap.view.export_csv(&s.mail.receipts);
                    let options = csv_save_dialog_options(&export);
                    let csv_body = export.content;
                    // What came of it is a notice, which a screen reader says too: a disk that's full or
                    // a file another app holds open mustn't look like it worked.
                    tx.save_file(options, move |s: &mut crate::app::App, result: rune::FileDialogResult, tx: &mut Tx| {
                        match result {
                            Ok(Some(path)) => match std::fs::write(&path, csv_body.as_bytes()) {
                                Ok(()) => s.say(crate::mail::NoticeKind::Info, crate::words::CSV_SAVED.to_owned(), tx),
                                Err(_) => s.say(crate::mail::NoticeKind::Failed, crate::words::CSV_NOT_SAVED.to_owned(), tx),
                            },
                            Ok(None) => {}
                            Err(_) => {
                                tx.copy(csv_body);
                                s.say(crate::mail::NoticeKind::Info, crate::words::CSV_COPIED.to_owned(), tx);
                            }
                        }
                    });
                    s.send(crate::mail::Event::CloseOverlay, tx);
                }
                other => {
                    s.mail.receipts_show(|r| r.apply(&other, now_ms));
                    s.mail.reconcile_receipts_filter();
                    tx.wake_at(tx.clock());
                }
            }
        },
        |s: &mut crate::app::App, tx: &mut Tx| {
            s.send(crate::mail::Event::CloseOverlay, tx);
        },
        |s: &mut crate::app::App, tx: &mut Tx| {
            s.send(crate::mail::Event::ReceiptsRetryLoad, tx);
        },
    )
    .modal(true, |s: &mut crate::app::App| {
        s.send_quiet(crate::mail::Event::CloseOverlay);
    })
    .modal_click_outside(true);
    let panel = k.elevate(panel, &k.elevation.overlay);
    let safe = f::safe();
    let top = safe[0] + if height < 720.0 { 32.0 } else { 88.0 };
    layer.push(
        el()
            .key("receipts-export-scrim")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .fill(k.c.scrim)
            .token_motion(k.motion.overlay)
            .a11y_hidden(),
    );
    layer.push(
        col()
            .key("receipts-export-layer")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .px(16.0)
            .pt(top)
            .items_center()
            .transition(Transition::none())
            .child(panel),
    );
}

/// Renders an understated quick copy-order-number pill (`#ORD-99281` / `Copied`) for list rows or
/// reader headers. Clicking writes the order code directly via `tx.copy(...)` and notifies
/// `on_copy` so the host can update `ReceiptsState::mark_copied` and display a confirmation toast.
pub fn copy_order_button<S: 'static>(
    k: &Kit,
    record: &ReceiptRecord,
    copied: bool,
    on_copy: impl Fn(&mut S, CopyOrderAction, &mut Tx) + 'static,
) -> Option<El> {
    let action = record.copy_order_action()?;
    let i = theme::ink(k.dark);
    let glyph = if copied {
        &glyphs::CHECK_SMALL
    } else {
        &glyphs::COPY
    };
    let display = if copied {
        "Copied".to_owned()
    } else {
        format!("#{}", truncate_code(&action.code, 18))
    };
    let tip = format!("Copy {} #{}", action.label.to_ascii_lowercase(), action.code);
    let a11y_label = format!("Copy {} number {}", action.label, action.code);
    let key = format!("receipts-copy-order-{}", record.key.row_key());

    let btn = row()
        .key(key)
        .role("button")
        .label(a11y_label)
        .help(tooltip::unless_touch(tip))
        .h(22.0)
        .px(7.0)
        .gap(4.0)
        .center_y()
        .radius(theme::craft::KEYCAP)
        .fill(if copied { i.selected } else { i.well })
        .border(1.0, if copied { i.chosen_edge } else { i.rule })
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_group()
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(Cursor::Pointer)
        .child(
            icon(glyph, 11.0)
                .color(if copied { i.text } else { i.muted })
                .group_color(i.text)
                .a11y_hidden(),
        )
        .child(
            text(display)
                .font(BADGE_FONT)
                .color(if copied { i.text } else { i.muted })
                .group_color(i.text)
                .a11y_hidden(),
        )
        .on_press_tx(move |s: &mut S, tx: &mut Tx| {
            tx.copy(action.code.clone());
            on_copy(s, action.clone(), tx);
        });

    Some(k.interactive(theme::craft::press(btn)))
}

/// Renders a quiet tabular amount/category pill for a receipt list row or reader metadata line.
pub fn record_meta_badge(k: &Kit, record: &ReceiptRecord) -> Option<El> {
    let amount = record.amount.as_ref()?;
    let i = theme::ink(k.dark);
    let amount_text = amount.format_display();
    let fg = if record.is_refund {
        k.c.success.fg
    } else {
        i.text
    };

    let mut badge = row()
        .key(format!("receipts-amount-{}", record.key.row_key()))
        .h(22.0)
        .px(7.0)
        .gap(5.0)
        .center_y()
        .radius(theme::craft::KEYCAP)
        .fill(i.chip)
        .child(text(amount_text).font(BADGE_FONT).color(fg));

    if record.is_refund {
        badge = badge.child(text("Refund").font(CHIP_COUNT_FONT).color(i.muted));
    }

    Some(badge)
}

fn truncate_code(code: &str, max_chars: usize) -> String {
    if code.chars().count() <= max_chars {
        return code.to_owned();
    }
    let keep = max_chars.saturating_sub(1);
    let mut out: String = code.chars().take(keep).collect();
    out.push('…');
    out
}

// -----------------------------------------------------------------------------
// Unit Tests
// -----------------------------------------------------------------------------

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use inbox_api::triage::{
        ActionEmphasis, ActionSlot, ConfirmationPolicy, DecidedBy, SummaryEligibility,
        ThreadSummary, ThreadTriageRow, Treatment, TriageState,
    };
    use inbox_api::{Card, Participant};
    use inbox_core::time::days_from_civil;
    use inbox_core::time::DAY_MS;
    use inbox_api::MailboxId;

    fn utc_ms(year: i64, month: u32, day: u32) -> i64 {
        days_from_civil(year, month, day) * DAY_MS + 12 * 3_600_000
    }

    fn fixed_clock(year: i64, month: u32, day: u32) -> LocalClock {
        LocalClock::new(utc_ms(year, month, day), 0)
    }

    fn make_summary(
        id: &str,
        sender: &str,
        sender_address: Option<&str>,
        subject: &str,
        preview: &str,
        date_ms: i64,
    ) -> Summary {
        Summary {
            key: Key::new("acct-1", id),
            facts: Card {
                account: "acct-1".to_owned(),
                id: id.to_owned(),
                subject: subject.to_owned(),
                date: date_ms,
                category: "Receipts".to_owned(),
                team: false,
                unread: false,
                starred: false,
                attachment: false,
                invite: false,
                messages: 1,
                sender: sender.to_owned(),
                preview: preview.to_owned(),
                sender_address: sender_address.map(str::to_owned),
                unread_count: 0,
                draft: false,
                basis: String::new(),
                arrived_at: None,
            },
            participants: sender.to_owned(),
            people: vec![Participant {
                name: sender.to_owned(),
                address: sender_address.map(str::to_owned),
                me: false,
                sender: true,
            }],
            lead: preview.to_owned(),
            mailboxes: vec![BUCKET_RECORDS.to_owned()],
            fresh: false,
            impostor: None,
            warning: None,
            signin: None,
            pinned: false,
            watched: false,
            reply_all: false,
            triage: Some(ThreadTriageRow {
                job: AplosJob::Record,
                bucket: SidebarBucket::ReceiptsRecords,
                section: None,
                treatment: Treatment::Hidden,
                state: TriageState::Ready,
                decided_by: DecidedBy::Facts,
                short_summary: None,
                due_date_ms: None,
                due_date_only: false,
                awaiting_reply: false,
                waiting_overdue: false,
                row_actions: Vec::new(),
                quote: None,
                why: None,
                triage_rev: 1,
            }),
        }
    }

    // ---- Scope & Bucket Predicates ----

    /// Receipts keeps what was filed, so Done leaves its row there; the inbox's places let it go.
    #[test]
    fn done_keeps_a_receipts_row_and_takes_a_newsletters() {
        let mut mail = crate::mail::Mail::new(inbox_core::Settings::default(), inbox_core::LocalClock::new(0, 0), &std::collections::HashMap::new());
        let key = inbox_api::Key::new("personal", "c1");
        for (bucket, stays) in [(SidebarBucket::ReceiptsRecords, true), (SidebarBucket::Newsletters, false), (SidebarBucket::EverythingElse, false)] {
            mail.step(crate::mail::Event::SetScope(crate::mail::dir::bucket_scope(bucket)), 0.0);
            assert_eq!(mail.archive_keeps_row(&key), stays, "{bucket:?}");
        }
    }

    /// Done in Receipts moves no row, so it always says what came of it: done, with an Undo, or
    /// that it already was.
    #[test]
    fn done_in_receipts_says_what_happened() {
        use crate::mail::{Event, Item, Mail, Notice, Req, UndoRef};
        use inbox_api::{Answer, MailAction};
        let clock = LocalClock::new(1_765_900_800_000, 0);
        let mut mail = Mail::new(inbox_core::Settings::default(), clock, &HashMap::new());
        mail.engine_ready();
        mail.step(Event::SetScope(crate::mail::dir::bucket_scope(SidebarBucket::ReceiptsRecords)), 0.0);
        let view = mail.pump().into_iter().find(|r| matches!(r, Req::View { .. })).expect("the list is asked for");
        let row = |id: &str| inbox_api::Row::Thread(make_summary(id, "Lumen", Some("billing@lumen.example"), "Payment received", "Amount paid: $84.20.", clock.now_ms - 60_000));
        let page = || inbox_api::ListPage {
            first_ordinal: 0,
            first_conversation: 0,
            revision: 1,
            epoch: 1,
            clock,
            title: "Receipts & Records".into(),
            rows_total: 2,
            count: inbox_api::Count { total: 2, unread: 0 },
            rows: vec![row("r1"), row("r2")],
            next: None,
            sections: Vec::new(),
            tabs: Vec::new(),
            active_tab: None,
        };
        mail.answer(view, Ok(Answer::View(page())), 0.1);
        let said = |m: &Mail| if let Notice::Shown { text, undo, .. } = m.notice() { Some((text.clone(), undo.clone())) } else { None };
        // The next action, with whatever the list asks for before it answered.
        let sent = |m: &mut Mail, now: f64| {
            for _ in 0..4 {
                let mut act = None;
                for r in m.pump() {
                    match r {
                        Req::Act { .. } => act = Some(r),
                        Req::View { .. } => drop(m.answer(r, Ok(Answer::View(page())), now)),
                        _ => {}
                    }
                }
                if let Some(act) = act {
                    return act;
                }
            }
            panic!("the action goes to the engine")
        };
        let key = |id: &str| Key::new("acct-1", id);

        // Still in the inbox: done, with an Undo. The row and the cursor stay.
        mail.step(Event::Point(Item::Thread(key("r1"))), 0.2);
        mail.step(Event::Archive, 0.3);
        assert_eq!(said(&mail), None, "not before the engine has answered");
        let act = sent(&mut mail, 0.35);
        mail.answer(act, Ok(Answer::Action(41)), 0.4);
        assert_eq!(said(&mail), Some(("Marked done · it stays here".to_owned(), UndoRef::Ready(41))));

        // Filed long ago: nothing to change or undo, and it says so. By the row's button too.
        for event in [Event::Archive, Event::ArchiveItem(Item::Thread(key("r1")))] {
            mail.step(event, 1.0);
            let act = sent(&mut mail, 1.05);
            mail.answer(act, Ok(Answer::NoChange), 1.1);
            assert_eq!(said(&mail), Some(("Already done · it stays here".to_owned(), UndoRef::None)));
        }

        // Several picked, as the demo sends them and as an account does.
        let both = vec![key("r1"), key("r2")];
        let mut fx = crate::mail::Effects::new();
        mail.bulk_keys(crate::mail::pick::Bulk::Archive, both.clone(), 2.0, &mut fx);
        assert_eq!(said(&mail).map(|s| s.0).as_deref(), Some("Marked done: 2 · they stay here"));
        let act = sent(&mut mail, 2.05);
        mail.answer(act, Ok(Answer::NoChange), 2.1);
        assert_eq!(said(&mail), Some(("Already done · they stay here".to_owned(), UndoRef::None)));
        for (answer, words) in [
            (Answer::Bulk { op: 42, conversations: 1, left: Vec::new() }, "Marked done: 1 · they stay here"),
            (Answer::NoChange, "Already done · they stay here"),
        ] {
            let id = 900;
            mail.show_notice(crate::mail::NoticeKind::Archived, "Marked done: 2 · they stay here".to_owned(), None, UndoRef::Pending(id), 3.0, &mut fx);
            mail.all_acts.push_back((id, "@bucket:records".to_owned(), MailAction::Archive, Vec::new(), Some(both.clone())));
            let req = Req::ActAll { id, scope: "@bucket:records".to_owned(), revision: 1, action: MailAction::Archive, except: Vec::new(), keys: Some(both.clone()), seen: Vec::new() };
            mail.answer(req, Ok(answer), 3.1);
            assert_eq!(said(&mail).map(|s| s.0).as_deref(), Some(words));
        }
        // Several deleted that had gone already: the notice doesn't go on saying they were.
        mail.show_notice(crate::mail::NoticeKind::Deleted, "Deleted 2".to_owned(), None, UndoRef::Pending(901), 4.0, &mut fx);
        mail.all_acts.push_back((901, "@inboxes".to_owned(), MailAction::Trash, Vec::new(), Some(both.clone())));
        let req = Req::ActAll { id: 901, scope: "@inboxes".to_owned(), revision: 1, action: MailAction::Trash, except: Vec::new(), keys: Some(both), seen: Vec::new() };
        mail.answer(req, Ok(Answer::NoChange), 4.1);
        assert_eq!(said(&mail), Some((crate::words::NOTHING_CHANGED.to_owned(), UndoRef::None)));
    }

    #[test]
    fn scope_and_bucket_predicates_match_wave_a() {
        let records = MailScope::Mailbox(MailboxId::new(BUCKET_RECORDS));
        let newsletters = MailScope::Mailbox(MailboxId::new(inbox_api::triage::BUCKET_NEWSLETTERS));
        assert!(is_records_scope(&records));
        assert!(!is_records_scope(&newsletters));
        assert!(!is_records_scope(&MailScope::Inboxes));

        let s = make_summary(
            "t1",
            "Stripe",
            Some("billing@stripe.com"),
            "Invoice #INV-100",
            "Amount due $25.00",
            utc_ms(2026, 12, 10),
        );
        assert!(belongs_to_records(&s));

        let mut other = s.clone();
        other.triage.as_mut().unwrap().bucket = SidebarBucket::Newsletters;
        other.triage.as_mut().unwrap().job = AplosJob::Read;
        assert!(!belongs_to_records(&other));
    }

    // ---- Amount Parsing ----

    #[test]
    fn parse_amount_handles_usd_eur_gbp_jpy_and_prefixed_dollars() {
        let usd = parse_amount("$42.18").unwrap();
        assert_eq!(usd.currency, "USD");
        assert_eq!(usd.minor_units, 4218);
        assert_eq!(usd.minor_digits, 2);
        assert!(!usd.is_refund);
        assert_eq!(usd.format_display(), "$42.18");
        assert_eq!(usd.format_decimal_plain(), "42.18");

        let gbp = parse_amount("£1,204.00").unwrap();
        assert_eq!(gbp.currency, "GBP");
        assert_eq!(gbp.minor_units, 120_400);
        assert_eq!(gbp.format_display(), "£1,204.00");

        let eur_comma = parse_amount("€12,50").unwrap();
        assert_eq!(eur_comma.currency, "EUR");
        assert_eq!(eur_comma.minor_units, 1250);
        assert_eq!(eur_comma.format_display(), "€12.50");

        let eur_thousands = parse_amount("€1.234,56").unwrap();
        assert_eq!(eur_thousands.currency, "EUR");
        assert_eq!(eur_thousands.minor_units, 123_456);

        let eur_suffix = parse_amount("49,99 €").unwrap();
        assert_eq!(eur_suffix.currency, "EUR");
        assert_eq!(eur_suffix.minor_units, 4999);

        let jpy = parse_amount("¥12,800").unwrap();
        assert_eq!(jpy.currency, "JPY");
        assert_eq!(jpy.minor_units, 12_800);
        assert_eq!(jpy.minor_digits, 0);
        assert_eq!(jpy.format_display(), "¥12,800");
        assert_eq!(jpy.format_decimal_plain(), "12800");

        let cad_prefix = parse_amount("CA$89.50").unwrap();
        assert_eq!(cad_prefix.currency, "CAD");
        assert_eq!(cad_prefix.minor_units, 8950);

        let cad_trailing = parse_amount("$89.50 CAD").unwrap();
        assert_eq!(cad_trailing.currency, "CAD");
        assert_eq!(cad_trailing.minor_units, 8950);
        assert_eq!(cad_trailing.format_display(), "CA$89.50");

        let chf = parse_amount("CHF 1'250.00").unwrap();
        assert_eq!(chf.currency, "CHF");
        assert_eq!(chf.minor_units, 125_000);
        assert_eq!(chf.format_display(), "CHF 1,250.00");

        let code_suffix = parse_amount("42.18 USD").unwrap();
        assert_eq!(code_suffix.currency, "USD");
        assert_eq!(code_suffix.minor_units, 4218);

        let short_decimal = parse_amount("$19.5").unwrap();
        assert_eq!(short_decimal.minor_units, 1950);

        let whole = parse_amount("$25").unwrap();
        assert_eq!(whole.minor_units, 2500);

        let zero = parse_amount("$0.00").unwrap();
        assert_eq!(zero.minor_units, 0);
        assert_eq!(zero.format_display(), "$0.00");

        let eur_dot_thousands = parse_amount("€1.200").unwrap();
        assert_eq!(eur_dot_thousands.currency, "EUR");
        assert_eq!(eur_dot_thousands.minor_units, 120_000);
        assert_eq!(eur_dot_thousands.format_display(), "€1,200.00");

        let kwd = parse_amount("KWD 12.345").unwrap();
        assert_eq!(kwd.currency, "KWD");
        assert_eq!(kwd.minor_digits, 3);
        assert_eq!(kwd.minor_units, 12_345);
        assert_eq!(kwd.format_display(), "KWD 12.345");
    }

    #[test]
    fn parse_amount_handles_negative_and_accounting_refund_formats() {
        let neg1 = parse_amount("-$42.18").unwrap();
        assert_eq!(neg1.minor_units, -4218);
        assert!(neg1.is_refund);
        assert_eq!(neg1.format_display(), "-$42.18");
        assert_eq!(neg1.format_decimal_plain(), "-42.18");

        let neg2 = parse_amount("$-15.00").unwrap();
        assert_eq!(neg2.minor_units, -1500);
        assert!(neg2.is_refund);

        let unicode_minus = parse_amount("\u{2212}€18,25").unwrap();
        assert_eq!(unicode_minus.currency, "EUR");
        assert_eq!(unicode_minus.minor_units, -1825);
        assert!(unicode_minus.is_refund);

        let parens = parse_amount("($99.95)").unwrap();
        assert_eq!(parens.currency, "USD");
        assert_eq!(parens.minor_units, -9995);
        assert!(parens.is_refund);
    }

    #[test]
    fn parse_amount_rejects_malformed_or_currency_less_strings() {
        assert!(parse_amount("").is_none());
        assert!(parse_amount("42.18").is_none());
        assert!(parse_amount("$").is_none());
        assert!(parse_amount("$12.345").is_none());
        assert!(parse_amount("$1,23.45").is_none());
        assert!(parse_amount("USD 99999999999999.00").is_none());
        assert!(parse_amount("Order #12345").is_none());
    }

    #[test]
    fn extract_amount_prefers_total_anchor_and_ignores_promos() {
        let promo_plus_total =
            "Save $20 on your next order! Subtotal: $80.00. Shipping: $5.00. Order total: $91.40.";
        let extracted = extract_amount_from_text(promo_plus_total).unwrap();
        assert_eq!(extracted.currency, "USD");
        assert_eq!(extracted.minor_units, 9140);

        let only_promo = "Get $15 off orders over $50 today only!";
        assert!(extract_amount_from_text(only_promo).is_none());

        let refund_text = "We issued a refund of $34.50 to your card ending in 4242.";
        let refund = extract_amount_from_text(refund_text).unwrap();
        assert_eq!(refund.minor_units, -3450);
        assert!(refund.is_refund);

        let euro_invoice = "Invoice #INV-992 ready — Balance due: 1.450,00 EUR by Dec 31.";
        let eur = extract_amount_from_text(euro_invoice).unwrap();
        assert_eq!(eur.currency, "EUR");
        assert_eq!(eur.minor_units, 145_000);
    }

    // ---- Currency Grouping & Rollups ----

    #[test]
    fn a_months_totals_never_show_half_an_amount() {
        let of = |words: &str| parse_amount(words).expect("an amount");
        let totals = rollup_currencies([&of("$1,296.00"), &of("€760.00"), &of("£46.30")]);
        let (all, letters) = (format_currency_rollup(&totals), |words: &str| words.chars().count() as f32);
        let amounts: Vec<String> = totals.iter().map(CurrencyTotal::format_net).collect();
        assert_eq!(currency_rollup_in(&totals, letters(&all), letters), all);
        let mut before = usize::MAX;
        for room in (0..letters(&all) as usize).rev() {
            let said = currency_rollup_in(&totals, room as f32, letters);
            assert!(letters(&said) <= room as f32, "{said:?} in {room}");
            let shown = amounts.iter().take_while(|a| said.contains(*a)).count();
            assert!(said.is_empty() || said == format!("{} + {} more", amounts[..shown].join(" · "), totals.len() - shown), "{said:?}");
            assert!(shown <= before);
            before = shown;
        }
    }

    #[test]
    fn rollup_currencies_separates_currencies_and_nets_refunds_exactly() {
        let a1 = MoneyAmount::new("USD", 10_000, false); // $100.00
        let a2 = MoneyAmount::new("USD", 4_250, false); // $42.50
        let a3 = MoneyAmount::new("USD", 2_000, true); // -$20.00 refund
        let e1 = MoneyAmount::new("EUR", 8_900, false); // €89.00
        let e2 = MoneyAmount::new("EUR", 1_100, false); // €11.00
        let j1 = MoneyAmount::new("JPY", 12_800, false); // ¥12,800

        let totals = rollup_currencies([&a1, &a2, &a3, &e1, &e2, &j1]);
        assert_eq!(totals.len(), 3);

        // Ordered by count desc: USD (3), EUR (2), JPY (1)
        assert_eq!(totals[0].currency, "USD");
        assert_eq!(totals[0].count, 3);
        assert_eq!(totals[0].refund_count, 1);
        assert_eq!(totals[0].spend_minor_units, 14_250);
        assert_eq!(totals[0].refund_minor_units, 2_000);
        assert_eq!(totals[0].net_minor_units, 12_250);
        assert_eq!(totals[0].format_net(), "$122.50");
        assert_eq!(totals[0].format_spend(), "$142.50");
        assert_eq!(totals[0].format_refund(), "$20.00");

        assert_eq!(totals[1].currency, "EUR");
        assert_eq!(totals[1].count, 2);
        assert_eq!(totals[1].net_minor_units, 10_000);
        assert_eq!(totals[1].format_net(), "€100.00");

        assert_eq!(totals[2].currency, "JPY");
        assert_eq!(totals[2].count, 1);
        assert_eq!(totals[2].net_minor_units, 12_800);
        assert_eq!(totals[2].format_net(), "¥12,800");

        assert_eq!(
            format_currency_rollup(&totals),
            "$122.50 · €100.00 · ¥12,800"
        );
        assert_eq!(format_currency_rollup(&[]), "—");
    }

    // ---- Merchant & Order Number Extraction ----

    #[test]
    fn merchant_extraction_strips_processor_and_role_noise() {
        let s1 = make_summary(
            "m1",
            "Blue Bottle Coffee via Square",
            Some("receipts@messaging.squareup.com"),
            "Receipt from Blue Bottle Coffee",
            "Total $6.75",
            utc_ms(2026, 12, 10),
        );
        let (name1, key1) = extract_merchant(&s1, None);
        assert_eq!(name1, "Blue Bottle Coffee");
        assert_eq!(key1, "blue bottle coffee");

        let s2 = make_summary(
            "m2",
            "Figma Billing",
            Some("billing@figma.com"),
            "Invoice #FIG-901",
            "Amount paid $45.00",
            utc_ms(2026, 12, 11),
        );
        let (name2, key2) = extract_merchant(&s2, None);
        assert_eq!(name2, "Figma");
        assert_eq!(key2, "figma");

        // Fallback to registrable domain when sender is an email address.
        let s3 = make_summary(
            "m3",
            "orders@mail.amazon.com",
            Some("orders@mail.amazon.com"),
            "Your Amazon.com order #112-4421980-3321004",
            "Order total: $54.99",
            utc_ms(2026, 12, 12),
        );
        let (name3, key3) = extract_merchant(&s3, None);
        assert_eq!(name3, "Amazon");
        assert_eq!(key3, "amazon");
    }

    #[test]
    fn order_and_confirmation_number_extraction_handles_common_patterns() {
        assert_eq!(
            extract_order_number_from_text("Your order #112-4421980-3321004 has shipped"),
            Some(("Order", "112-4421980-3321004".to_owned()))
        );
        assert_eq!(
            extract_order_number_from_text("Invoice No. INV-2026-0412 is ready"),
            Some(("Invoice", "INV-2026-0412".to_owned()))
        );
        assert_eq!(
            extract_order_number_from_text("United Airlines Confirmation Code: XK94LM"),
            Some(("Confirmation", "XK94LM".to_owned()))
        );
        assert_eq!(
            extract_order_number_from_text("Booking Ref: H7M2PQ — Marriott Downtown"),
            Some(("Booking", "H7M2PQ".to_owned()))
        );
        // Should not treat plain English words or bare calendar years as order numbers.
        assert_eq!(
            extract_order_number_from_text("Your order summary is ready for 2026"),
            None
        );
    }

    #[test]
    fn thread_triage_facts_override_heuristics_for_merchant_amount_and_code() {
        let s = make_summary(
            "f1",
            "noreply@notifications.example",
            Some("noreply@notifications.example"),
            "Your document is ready",
            "Open to view details.",
            utc_ms(2026, 12, 14),
        );
        let detail = ThreadTriage {
            row: s.triage.clone().unwrap(),
            summary: Some(ThreadSummary {
                lead: "Annual hosting invoice from Fastly.".to_owned(),
                bullets: vec![],
                hero: None,
                facts: vec![
                    SummaryFact {
                        label: "Merchant".to_owned(),
                        value: "Fastly".to_owned(),
                        copyable: false,
                    },
                    SummaryFact {
                        label: "Amount".to_owned(),
                        value: "$240.00".to_owned(),
                        copyable: true,
                    },
                    SummaryFact {
                        label: "Invoice #".to_owned(),
                        value: "FSL-88412".to_owned(),
                        copyable: true,
                    },
                ],
                open_questions: Vec::new(),
                settled: Vec::new(),
                eligibility: SummaryEligibility::Recommended,
                provenance_msg_id: None,
            }),
            reader_actions: vec![SuggestedAction {
                id: "pay".to_owned(),
                kind: ActionKind::PayInvoice,
                slot: ActionSlot::ReaderAction,
                emphasis: ActionEmphasis::Primary,
                label: "Pay $240.00".to_owned(),
                detail: None,
                url: Some("https://fastly.example/pay".to_owned()),
                code: None,
                draft_body: None,
                target_bucket: None,
                target_section: None,
                confirm: ConfirmationPolicy::Direct,
                opened_ms: None,
                executed: false,
                dismissed: false,
            }],
            quick_replies: Vec::new(),
            confidence: 0.96,
            sure: true,
            prompt_injection_suspected: false,
            model: None,
        };

        let mut details = HashMap::new();
        details.insert(s.key.clone(), detail);

        let clock = fixed_clock(2026, 12, 17);
        let state = ReceiptsState::default();
        let view = ReceiptsView::build_with_details(&[s.clone()], &details, &state, &clock);

        assert_eq!(view.records.len(), 1);
        let rec = &view.records[0];
        assert_eq!(rec.merchant, "Fastly");
        assert_eq!(rec.category, ReceiptCategory::Invoices);
        assert_eq!(rec.amount.as_ref().map(|a| a.minor_units), Some(24_000));
        assert_eq!(rec.order_number.as_deref(), Some("FSL-88412"));
        assert_eq!(rec.order_label, "Invoice");

        let copy = view.copy_order_action(&s.key).unwrap();
        assert_eq!(copy.code, "FSL-88412");
        assert_eq!(copy.toast_message, "Invoice #FSL-88412 copied");
    }

    // ---- Filtering, Month Grouping & CSV Export ----

    fn sample_records_fixture() -> Vec<Summary> {
        vec![
            make_summary(
                "r-inv-dec",
                "Vercel Billing",
                Some("billing@vercel.com"),
                "Invoice #INV-2026-1201",
                "Amount due: $20.00 for Pro plan.",
                utc_ms(2026, 12, 15),
            ),
            make_summary(
                "r-ord-dec",
                "Amazon",
                Some("auto-confirm@amazon.com"),
                "Your Amazon.com order #112-4421980-3321004",
                "Order total: $128.50. Arriving Thursday.",
                utc_ms(2026, 12, 12),
            ),
            make_summary(
                "r-trv-dec",
                "United Airlines",
                Some("receipts@united.com"),
                "eTicket Itinerary and Receipt — Confirmation #XK94LM",
                "Flight SFO to JFK. Total charged: $412.00.",
                utc_ms(2026, 12, 5),
            ),
            make_summary(
                "r-tax-nov",
                "DocuSign",
                Some("dse@docusign.net"),
                "Completed: 2026 Form 1099-NEC Tax Statement",
                "Your signed tax document is ready for download.",
                utc_ms(2026, 11, 20),
            ),
            make_summary(
                "r-eur-nov",
                "Linear",
                Some("billing@linear.app"),
                "Invoice #LIN-8812",
                "Total paid: €48,00 for November billing.",
                utc_ms(2026, 11, 2),
            ),
            make_summary(
                "r-ref-nov",
                "REI",
                Some("orders@rei.com"),
                "Refund processed for Order #REI-55109",
                "We issued a refund of $28.50 to your Visa.",
                utc_ms(2026, 11, 10),
            ),
        ]
    }

    #[test]
    fn filtering_and_month_grouping_produce_exact_rollups_and_flat_rows() {
        let rows = sample_records_fixture();
        let clock = fixed_clock(2026, 12, 17);
        let mut state = ReceiptsState::default();

        // All records across Dec & Nov 2026.
        let view = ReceiptsView::build(&rows, &state, &clock);
        assert_eq!(view.total_records, 6);
        assert_eq!(view.category_counts.all, 6);
        assert_eq!(view.category_counts.invoices, 2);
        assert_eq!(view.category_counts.orders, 2);
        assert_eq!(view.category_counts.travel, 1);
        assert_eq!(view.category_counts.tax_legal, 1);

        // Current month (Dec 2026): $20 + $128.50 + $412 = $560.50
        assert_eq!(view.current_month, YearMonth::new(2026, 12).unwrap());
        assert_eq!(view.current_month_count, 3);
        assert_eq!(view.current_month_totals_display(), "$560.50");

        // All-time totals: USD = $560.50 - $28.50 refund = $532.00; EUR = €48.00
        assert_eq!(view.totals_display(), "$532.00 · €48.00");

        // Month groups sorted newest first: Dec 2026 then Nov 2026.
        assert_eq!(view.months.len(), 2);
        assert_eq!(view.months[0].month, YearMonth::new(2026, 12).unwrap());
        assert_eq!(view.months[0].record_count, 3);
        assert_eq!(view.months[0].totals_display(), "$560.50");
        assert_eq!(view.months[1].month, YearMonth::new(2026, 11).unwrap());
        assert_eq!(view.months[1].record_count, 3);
        // Nov 2026 has 1 EUR (€48.00) and 1 USD refund (-$28.50); tie on count breaks by abs magnitude (€48 > $28.50).
        assert_eq!(view.months[1].totals_display(), "€48.00 · -$28.50");

        // Collapsing Dec hides its 3 children in visible_rows().
        let dec = YearMonth::new(2026, 12).unwrap();
        state.toggle_month(dec);
        let collapsed_view = ReceiptsView::build(&rows, &state, &clock);
        let flat = collapsed_view.visible_rows(&state);
        // Dec header + Nov header + 3 Nov rows = 5 visible rows.
        assert_eq!(flat.len(), 5);
        assert!(matches!(
            flat[0],
            ReceiptsRow::MonthHeader {
                month,
                collapsed: true,
                ..
            } if month == dec
        ));

        // Filter to Invoices only.
        state.toggle_month(dec);
        state.set_filter(ReceiptFilter::Invoices);
        let inv_view = ReceiptsView::build(&rows, &state, &clock);
        assert_eq!(inv_view.records.len(), 2);
        assert_eq!(inv_view.totals_display(), "€48.00 · $20.00");
        // Category chip counts still reflect all categories in the period!
        assert_eq!(inv_view.category_counts.orders, 2);
        assert_eq!(inv_view.category_counts.travel, 1);
        assert_eq!(inv_view.category_counts.tax_legal, 1);

        // Filter to Travel.
        state.set_filter(ReceiptFilter::Travel);
        let trv_view = ReceiptsView::build(&rows, &state, &clock);
        assert_eq!(trv_view.records.len(), 1);
        assert_eq!(trv_view.records[0].merchant, "United Airlines");
        assert_eq!(trv_view.records[0].order_number.as_deref(), Some("XK94LM"));

        // Filter to Tax/Legal.
        state.set_filter(ReceiptFilter::TaxLegal);
        let tax_view = ReceiptsView::build(&rows, &state, &clock);
        assert_eq!(tax_view.records.len(), 1);
        assert_eq!(tax_view.records[0].merchant, "DocuSign");

        // Period filter: ThisMonth (Dec 2026 only).
        state.set_filter(ReceiptFilter::All);
        state.set_period(PeriodFilter::ThisMonth);
        let dec_only = ReceiptsView::build(&rows, &state, &clock);
        assert_eq!(dec_only.records.len(), 3);
        assert_eq!(dec_only.months.len(), 1);
        assert_eq!(dec_only.totals_display(), "$560.50");

        // Search query matches order number or merchant.
        state.set_period(PeriodFilter::AllTime);
        state.set_search_query("LIN-8812");
        let searched = ReceiptsView::build(&rows, &state, &clock);
        assert_eq!(searched.records.len(), 1);
        assert_eq!(searched.records[0].merchant, "Linear");
    }

    #[test]
    fn a_due_date_exports_as_the_day_the_mail_names_in_every_zone() {
        // Jan 5, 2027, a date with no time: kept at its UTC midnight.
        let jan5 = utc_ms(2027, 1, 5).div_euclid(86_400_000) * 86_400_000;
        let mut s = make_summary("t1", "Stratus Cloud", Some("billing@stratus.example"), "Invoice #INV-100", "Amount due $25.00", utc_ms(2026, 12, 10));
        let t = s.triage.as_mut().unwrap();
        (t.due_date_ms, t.due_date_only) = (Some(jan5), true);
        for offset in [-8 * 3600, 0, 9 * 3600] {
            let r = ReceiptRecord::from_summary(0, &s, None, &LocalClock::new(utc_ms(2026, 12, 17), offset));
            assert_eq!(r.due_date_iso.as_deref(), Some("2027-01-05"), "offset {offset}");
        }
    }

    #[test]
    fn csv_export_escapes_rfc4180_and_neutralizes_formula_injection() {
        assert_eq!(csv_escape_field("plain", true), "plain");
        assert_eq!(csv_escape_field("Acme, Inc.", true), "\"Acme, Inc.\"");
        assert_eq!(csv_escape_field("Say \"Hi\"", true), "\"Say \"\"Hi\"\"\"");
        assert_eq!(csv_escape_field("=SUM(A1:A2)", true), "'=SUM(A1:A2)");
        // Negative numeric amounts keep their leading minus when neutralize_formula is false.
        assert_eq!(csv_escape_field("-28.50", false), "-28.50");

        let mut rows = sample_records_fixture();
        rows[0].facts.subject = "=HYPERLINK(\"http://evil.example\"), Invoice #INV-2026-1201".to_owned();
        let clock = fixed_clock(2026, 12, 17);
        let mut state = ReceiptsState::default();
        state.set_filter(ReceiptFilter::Invoices);
        state.set_period(PeriodFilter::ThisMonth);

        let view = ReceiptsView::build(&rows, &state, &clock);
        let csv = view.export_csv(&state);
        assert_eq!(csv.suggested_filename, "aplos-receipts-invoices-2026-12.csv");
        assert_eq!(csv.row_count, 1);
        assert_eq!(csv.mime_type, "text/csv;charset=utf-8");

        let lines: Vec<&str> = csv.content.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], CSV_HEADER);
        assert!(lines[1].starts_with("2026-12-15,2026-12,Vercel,Invoice,20.00,USD,false,INV-2026-1201,"));
        assert!(lines[1].contains("\"'=HYPERLINK(\"\"http://evil.example\"\"), Invoice #INV-2026-1201\""));
    }

    #[test]
    fn copy_feedback_timer_and_state_apply_work_deterministically() {
        let mut state = ReceiptsState::default();
        let key = Key::new("acct-1", "r-ord-dec");
        let action = CopyOrderAction {
            thread_key: key.clone(),
            label: "Order",
            code: "112-4421980-3321004".to_owned(),
            toast_message: "Order #112-4421980-3321004 copied".to_owned(),
        };

        let t0 = 1_000_000;
        state.apply(&ReceiptsUiAction::CopyOrder(action), t0);
        assert!(state.is_recently_copied(&key, t0 + 1_000));
        assert!(!state.is_recently_copied(&key, t0 + COPY_FEEDBACK_MS));
        assert!(!state.is_recently_copied(&Key::new("acct-1", "other"), t0 + 500));
    }

    #[test]
    fn rune_primitives_build_cleanly_in_light_and_dark_themes() {
        let rows = sample_records_fixture();
        let clock = fixed_clock(2026, 12, 17);
        let state = ReceiptsState::default();
        let view = ReceiptsView::build(&rows, &state, &clock);

        #[derive(Default)]
        struct DummyState;

        for dark in [false, true] {
            let mut look = theme::look();
            look.dark = dark;
            let k = theme::kit(look);

            let _header = summary_header_strip::<DummyState>(&k, &state, &view, |_, _, _| {});
            let _chips = filter_chips_row::<DummyState>(&k, state.filter, view.category_counts, |_, _, _| {});
            let _month = month_group_header::<DummyState>(&k, &view.months[0], |_, _, _| {});
            let _month_first = month_group_header_row::<DummyState>(&k, &view.months[0], true, |_, _, _| {});
            let _export_modal = export_modal_panel::<DummyState>(&k, &state, &view, false, |_, _, _| {}, |_, _| {});
            let _copy = copy_order_button::<DummyState>(&k, &view.records[0], false, |_, _, _| {});
            let _copy_done = copy_order_button::<DummyState>(&k, &view.records[0], true, |_, _, _| {});
            let _badge = record_meta_badge(&k, &view.records[0]);
            assert!(_copy.is_some());
            assert!(_copy_done.is_some());
            assert!(_badge.is_some());
        }
    }

    #[test]
    fn receipts_state_rev_increments_on_mutations() {
        let mut state = ReceiptsState::default();
        assert_eq!(state.rev, 0);
        state.set_filter(ReceiptFilter::Invoices);
        assert_eq!(state.rev, 1);
        state.set_filter(ReceiptFilter::Invoices);
        assert_eq!(state.rev, 1);
        state.set_period(PeriodFilter::ThisMonth);
        assert_eq!(state.rev, 2);
        state.toggle_month(YearMonth::new(2026, 12).unwrap());
        assert_eq!(state.rev, 3);
    }

    #[test]
    fn year_month_boundaries_and_local_timezone_grouping_are_exact() {
        let jan = YearMonth::new(2026, 1).unwrap();
        assert_eq!(jan.prev(), YearMonth::new(2025, 12).unwrap());
        assert_eq!(jan.prev().next(), jan);
        assert!(YearMonth::new(2026, 0).is_none());
        assert!(YearMonth::new(2026, 13).is_none());

        // 2026-12-01 02:00 UTC is 2026-11-30 18:00 in UTC-8.
        let dec1_0200_utc = days_from_civil(2026, 12, 1) * DAY_MS + 2 * 3_600_000;
        let pst_clock = LocalClock::new(dec1_0200_utc, -8 * 3600);
        assert_eq!(
            YearMonth::from_ms(dec1_0200_utc, &pst_clock),
            YearMonth::new(2026, 11).unwrap()
        );
        let utc_clock = LocalClock::new(dec1_0200_utc, 0);
        assert_eq!(
            YearMonth::from_ms(dec1_0200_utc, &utc_clock),
            YearMonth::new(2026, 12).unwrap()
        );
    }

    #[test]
    fn deduplication_merchant_rollup_and_other_category_filtering() {
        let mut rows = vec![
            make_summary(
                "dup-1",
                "Stripe Billing",
                Some("billing@stripe.com"),
                "Invoice #ST-101",
                "Amount paid: $30.00",
                utc_ms(2026, 12, 10),
            ),
            // Duplicate key should be ignored.
            make_summary(
                "dup-1",
                "Stripe Billing",
                Some("billing@stripe.com"),
                "Invoice #ST-101",
                "Amount paid: $30.00",
                utc_ms(2026, 12, 10),
            ),
            make_summary(
                "st-2",
                "Stripe, Inc.",
                Some("receipts@stripe.com"),
                "Invoice #ST-102",
                "Amount paid: $45.00",
                utc_ms(2026, 12, 14),
            ),
            make_summary(
                "misc-1",
                "City Library",
                Some("notices@library.example"),
                "Card renewal confirmation",
                "Your library membership record has been archived.",
                utc_ms(2026, 12, 16),
            ),
        ];
        rows[3].facts.category = "Records".to_owned();

        let clock = fixed_clock(2026, 12, 17);
        let mut state = ReceiptsState::default();
        let all_view = ReceiptsView::build(&rows, &state, &clock);
        assert_eq!(all_view.records.len(), 3);
        assert_eq!(all_view.category_counts.invoices, 2);
        assert_eq!(all_view.category_counts.other, 1);
        assert_eq!(all_view.totals_display(), "$75.00");

        // Stripe Billing + Stripe, Inc. normalize into a single merchant rollup.
        assert_eq!(all_view.top_merchants[0].merchant_key, "stripe");
        assert_eq!(all_view.top_merchants[0].record_count, 2);
        assert_eq!(
            format_currency_rollup(&all_view.top_merchants[0].totals),
            "$75.00"
        );

        // Selecting Invoices hides the Other record.
        state.set_filter(ReceiptFilter::Invoices);
        let inv_view = ReceiptsView::build(&rows, &state, &clock);
        assert_eq!(inv_view.records.len(), 2);

        let export = inv_view.export_csv(&state);
        let dialog = csv_save_dialog_options(&export);
        assert_eq!(
            dialog.file_name.as_deref(),
            Some("aplos-receipts-invoices-all.csv")
        );
        assert_eq!(dialog.filters.len(), 1);
    }

    #[test]
    fn visible_filters_and_export_modal_omit_empty_categories_in_canonical_order() {
        let clock = fixed_clock(2026, 12, 17);
        // Only Invoices (2) and Travel (1) present; Orders == 0 and Tax/Legal == 0.
        let rows = vec![
            make_summary(
                "inv-1",
                "Vercel",
                Some("billing@vercel.com"),
                "Invoice #INV-2026-1201 for December",
                "Amount due: $20.00",
                utc_ms(2026, 12, 15),
            ),
            make_summary(
                "inv-2",
                "Linear",
                Some("billing@linear.app"),
                "Invoice #LIN-8812",
                "Total charged: €48.00",
                utc_ms(2026, 11, 20),
            ),
            make_summary(
                "trv-1",
                "United Airlines",
                Some("receipts@united.com"),
                "Flight receipt & eTicket confirmation XK94LM",
                "Total paid: $412.00",
                utc_ms(2026, 12, 8),
            ),
        ];
        let state = ReceiptsState::default();
        let view = ReceiptsView::build(&rows, &state, &clock);

        assert_eq!(view.category_counts.all, 3);
        assert_eq!(view.category_counts.invoices, 2);
        assert_eq!(view.category_counts.orders, 0);
        assert_eq!(view.category_counts.travel, 1);
        assert_eq!(view.category_counts.tax_legal, 0);
        assert_eq!(
            view.category_counts.visible_filters(),
            vec![ReceiptFilter::All, ReceiptFilter::Invoices, ReceiptFilter::Travel]
        );

        // Render the Export & Spend Summary modal and inspect the category chip keys and labels.
        struct ModalHost {
            state: ReceiptsState,
            view: ReceiptsView,
        }
        fn modal_view(s: &ModalHost, _cx: &mut rune::Cx<ModalHost>) -> El {
            let k = theme::kit(theme::look());
            export_modal_panel::<ModalHost>(&k, &s.state, &s.view, false, |_, _, _| {}, |_, _| {})
        }
        let mut rt = rune::Runtime::new(
            ModalHost { state, view },
            modal_view,
            (600.0, 700.0),
            rune::Env { scale: 1.0, system_dark: false },
        );
        rt.frame(0.0);
        let chips: Vec<(String, String)> = rt
            .elements()
            .into_iter()
            .filter_map(|e| {
                let key = e.key?;
                if key.starts_with("receipts-chip-") {
                    Some((key, e.label.unwrap_or_default()))
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(
            chips,
            vec![
                ("receipts-chip-all".to_owned(), "All (3)".to_owned()),
                ("receipts-chip-invoices".to_owned(), "Invoices (2)".to_owned()),
                ("receipts-chip-travel".to_owned(), "Travel (1)".to_owned()),
            ]
        );
    }

    #[test]
    fn empty_selected_category_falls_back_to_all_across_period_and_reconcile() {
        let rows = sample_records_fixture();
        let clock = fixed_clock(2026, 12, 17);
        let mut state = ReceiptsState::default();

        // Tax/Legal exists in November (AllTime has 1 Tax/Legal record), but December (ThisMonth)
        // has 0 Tax/Legal records (only Invoices, Orders, Travel).
        state.set_filter(ReceiptFilter::TaxLegal);
        let all_time = ReceiptsView::build(&rows, &state, &clock);
        assert_eq!(all_time.effective_filter, ReceiptFilter::TaxLegal);
        assert_eq!(all_time.records.len(), 1);

        // Switching period to ThisMonth leaves Tax/Legal at 0 -> effective_filter falls back to All.
        state.set_period(PeriodFilter::ThisMonth);
        let dec_view = ReceiptsView::build(&rows, &state, &clock);
        assert_eq!(dec_view.category_counts.tax_legal, 0);
        assert_eq!(dec_view.effective_filter, ReceiptFilter::All);
        assert_eq!(dec_view.records.len(), 3);
        assert_eq!(
            dec_view.category_counts.visible_filters(),
            vec![
                ReceiptFilter::All,
                ReceiptFilter::Invoices,
                ReceiptFilter::Orders,
                ReceiptFilter::Travel,
            ]
        );
        assert_eq!(
            dec_view.export_csv(&state).suggested_filename,
            "aplos-receipts-2026-12.csv"
        );

        // Reconciling state resets the stored filter back to All cleanly.
        state.reconcile_filter(dec_view.category_counts);
        assert_eq!(state.filter, ReceiptFilter::All);

        // With zero total records, only `All` remains visible.
        let empty_view = ReceiptsView::build(&[], &state, &clock);
        assert_eq!(empty_view.category_counts.visible_filters(), vec![ReceiptFilter::All]);
        assert_eq!(empty_view.effective_filter, ReceiptFilter::All);
    }

    mod cache_tests {
        use super::*;
        use crate::mail::{Event, Item, Mail};
        use crate::parts::sidebar::tests::{full_directory, mail_with};
        use inbox_api::{Count, ListPage, Row};
        use inbox_core::MailScope;
        use std::rc::Rc;

        fn records_mail(rows: Vec<Summary>, clock: LocalClock) -> Mail {
            let mut mail = mail_with(full_directory());
            mail.route.scope = crate::mail::dir::bucket_scope(inbox_api::SidebarBucket::ReceiptsRecords);
            mail.clock = clock;
            let count = Count { total: rows.len(), unread: rows.iter().filter(|r| r.facts.unread).count() };
            let page = ListPage {
                revision: 1,
                epoch: mail.epoch(),
                title: "Receipts & Records".to_owned(),
                rows_total: rows.len(),
                first_ordinal: 0,
                first_conversation: 0,
                rows: rows.into_iter().map(Row::Thread).collect(),
                next: None,
                count,
                tabs: Vec::new(),
                sections: Vec::new(),
                active_tab: None,
                clock,
            };
            let mut list = crate::mail::List::from_page(page);
            list.version = mail.list.version.wrapping_add(1);
            mail.list = list;
            mail
        }

        fn assert_fresh(mail: &Mail, snap: &ReceiptsSnapshot) {
            let fresh = build_receipts_snapshot(mail, snap.stamp_hash);
            assert_eq!(snap, &fresh);
        }

        #[test]
        fn first_time_shop_gets_amount_via_live_snapshot() {
            let clock = fixed_clock(2026, 12, 17);
            let dec = utc_ms(2026, 12, 14);
            let first_shop = make_summary(
                "live-first-shop",
                "First-Time Roasters",
                Some("receipts@firstroasters.example"),
                "Order receipt #1001",
                "Total paid: $50.00",
                dec,
            );
            let mut impostor_shop = make_summary(
                "live-impostor-shop",
                "First-Time Roasters",
                Some("receipts@firstroast3rs.example"),
                "Order receipt #1002",
                "Total paid: $60.00",
                dec,
            );
            impostor_shop.impostor = Some(inbox_api::Impostor::Lookalike {
                domain: "firstroast3rs.example".into(),
                like: "firstroasters.example".into(),
            });
            let mut warned_shop = make_summary(
                "live-warned-shop",
                "First-Time Roasters",
                Some("billing@other.example"),
                "Order receipt #1003",
                "Total paid: $70.00",
                dec,
            );
            warned_shop.warning = Some("Name also used by firstroasters.example".into());

            let mail = records_mail(vec![first_shop, impostor_shop, warned_shop], clock);
            let snap = mail.receipts_snapshot();
            let by_id = |id: &str| {
                snap.view
                    .records
                    .iter()
                    .find(|r| r.key.id == id)
                    .and_then(|r| r.amount.as_ref())
                    .map(MoneyAmount::format_display)
            };
            assert_eq!(by_id("live-first-shop").as_deref(), Some("$50.00"));
            assert_eq!(by_id("live-impostor-shop"), None);
            assert_eq!(by_id("live-warned-shop"), None);
            assert_eq!(snap.view.totals_display(), "$50.00");
            assert_eq!(snap.view.months[0].missing_amount_count, 2);
        }

        #[test]
        fn cache_hit_reuses_snapshot_across_hover_cursor_and_picks() {
            let clock = fixed_clock(2026, 12, 17);
            let mut mail = records_mail(sample_records_fixture(), clock);
            let a = mail.receipts_snapshot();
            let b = mail.receipts_snapshot();
            assert!(Rc::ptr_eq(&a, &b), "unchanged inputs must reuse kept snapshot");
            assert_eq!(mail.receipts_drawn().as_deref(), Some(a.drawn.as_ref()));

            let first_key = a.drawn.keys[0].clone();
            let _ = mail.step(Event::Hover(Item::Thread(first_key.clone()), [300.0, 200.0]), 1.0);
            let _ = mail.step(Event::Move(1), 2.0);
            let _ = mail.step(Event::TogglePick, 3.0);
            let c = mail.receipts_snapshot();
            assert!(Rc::ptr_eq(&a, &c), "hover, J/K, and picking must not bust the model cache");
            assert_fresh(&mail, &c);
        }

        #[test]
        fn cache_invalidates_on_new_changed_and_buffered_mail() {
            let clock = fixed_clock(2026, 12, 17);
            let mut rows = sample_records_fixture();
            let mut mail = records_mail(rows.clone(), clock);
            let a = mail.receipts_snapshot();

            // 1. Adding a new receipt row (published, as `List::reindex` / `publish_keys` does).
            rows.push(make_summary(
                "rec-extra",
                "Trackline",
                Some("billing@trackline.example"),
                "Invoice #TRK-42",
                "Total paid: $16.00",
                utc_ms(2026, 12, 16),
            ));
            mail.list.held.push(Row::Thread(rows.last().unwrap().clone()));
            mail.list.total += 1;
            mail.list.publish_keys();
            let b = mail.receipts_snapshot();
            assert!(!Rc::ptr_eq(&a, &b));
            assert_eq!(b.view.records.len(), a.view.records.len() + 1);
            assert_fresh(&mail, &b);

            // 2. Changing an existing receipt in place (read state / amount via version bump).
            if let Row::Thread(s) = &mut mail.list.held[0] {
                s.facts.unread = !s.facts.unread;
            }
            mail.list.version = mail.list.version.wrapping_add(1);
            let c = mail.receipts_snapshot();
            assert!(!Rc::ptr_eq(&b, &c));
            assert_fresh(&mail, &c);

            // 3. Buffered page append via List::place stays cached until published (`publish_keys`),
            //    so background pages at thousands of rows don't rebuild the view on every page.
            let ver_before = mail.list.version;
            let buffered = make_summary(
                "rec-buffered",
                "Paybridge",
                Some("receipts@paybridge.example"),
                "Receipt #PB-999",
                "Paid $9.00",
                utc_ms(2026, 12, 15),
            );
            mail.list.total += 1;
            let end = mail.list.end();
            let can_buffer = mail.list.place(end, vec![Row::Thread(buffered)], None);
            assert!(can_buffer && mail.list.version == ver_before);
            let d = mail.receipts_snapshot();
            assert!(Rc::ptr_eq(&c, &d), "unpublished buffered append must stay cached until published");
            assert_fresh(&mail, &d);

            mail.list.publish_keys();
            let e = mail.receipts_snapshot();
            assert!(!Rc::ptr_eq(&c, &e), "publishing buffered append must invalidate cache");
            assert_eq!(e.view.records.len(), c.view.records.len() + 1);
            assert_fresh(&mail, &e);
        }

        #[test]
        fn cache_invalidates_on_set_sent_files() {
            let clock = fixed_clock(2026, 12, 17);
            let mut rows = sample_records_fixture();
            let target_key = rows[0].key.clone();
            rows[0].facts.attachment = false;
            let mut mail = records_mail(rows, clock);

            let a = mail.receipts_snapshot();
            assert!(!a.view.record_by_key(&target_key).unwrap().has_attachment);

            mail.set_sent_files(vec![target_key.clone()]);
            let b = mail.receipts_snapshot();
            assert!(!Rc::ptr_eq(&a, &b));
            assert!(b.view.record_by_key(&target_key).unwrap().has_attachment);
            assert_fresh(&mail, &b);
        }

        #[test]
        fn cache_invalidates_on_corrected_sort_of_record() {
            let clock = fixed_clock(2026, 12, 17);
            let mut mail = records_mail(sample_records_fixture(), clock);
            let a = mail.receipts_snapshot();

            // Bumping `ai.triage_rev` alone invalidates.
            mail.ai.triage_rev = mail.ai.triage_rev.wrapping_add(1);
            let b = mail.receipts_snapshot();
            assert!(!Rc::ptr_eq(&a, &b));
            assert_fresh(&mail, &b);

            // Corrected triage metadata on a held summary + version/triage_rev update changes classification.
            if let Row::Thread(s) = &mut mail.list.held[0] {
                s.facts.subject = "Signed NDA agreement".to_owned();
                s.facts.preview = "Executed Signform contract".to_owned();
            }
            mail.list.version = mail.list.version.wrapping_add(1);
            mail.ai.triage_rev = mail.ai.triage_rev.wrapping_add(1);
            let c = mail.receipts_snapshot();
            assert!(!Rc::ptr_eq(&b, &c));
            assert_ne!(b.view.category_counts, c.view.category_counts);
            assert_fresh(&mail, &c);
        }

        #[test]
        fn cache_invalidates_on_account_or_place_change() {
            let clock = fixed_clock(2026, 12, 17);
            let mut mail = records_mail(sample_records_fixture(), clock);
            let a = mail.receipts_snapshot();

            // Changing epoch alone invalidates.
            mail.epoch = mail.epoch.wrapping_add(1);
            let b = mail.receipts_snapshot();
            assert!(!Rc::ptr_eq(&a, &b));
            assert_fresh(&mail, &b);

            // Changing band_scope alone (e.g. account/place switch) invalidates.
            mail.route.scope = MailScope::Inboxes;
            let c = mail.receipts_snapshot();
            assert!(!Rc::ptr_eq(&b, &c));
            assert_fresh(&mail, &c);
        }

        #[test]
        fn cache_invalidates_on_every_receipts_state_field_even_without_rev_bump() {
            let clock = fixed_clock(2026, 12, 17);
            let mut mail = records_mail(sample_records_fixture(), clock);

            // 1. filter (direct mutation without bumping rev)
            let s0 = mail.receipts_snapshot();
            mail.receipts.filter = ReceiptFilter::Invoices;
            let s1 = mail.receipts_snapshot();
            assert!(!Rc::ptr_eq(&s0, &s1));
            assert_eq!(s1.view.effective_filter, ReceiptFilter::Invoices);
            assert_fresh(&mail, &s1);

            // 2. period (direct mutation without bumping rev)
            mail.receipts.filter = ReceiptFilter::All;
            let s2 = mail.receipts_snapshot();
            mail.receipts.period = PeriodFilter::ThisMonth;
            let s3 = mail.receipts_snapshot();
            assert!(!Rc::ptr_eq(&s2, &s3));
            assert!(s3.view.records.len() < s2.view.records.len());
            assert_fresh(&mail, &s3);

            // 3. grouped_by_month (direct mutation without bumping rev)
            mail.receipts.period = PeriodFilter::AllTime;
            let s4 = mail.receipts_snapshot();
            mail.receipts.grouped_by_month = false;
            let s5 = mail.receipts_snapshot();
            assert!(!Rc::ptr_eq(&s4, &s5));
            assert_fresh(&mail, &s5);

            // 4. search_query (direct mutation without bumping rev)
            mail.receipts.grouped_by_month = true;
            let s6 = mail.receipts_snapshot();
            mail.receipts.search_query = "INV-2026-1201".to_owned();
            let s7 = mail.receipts_snapshot();
            assert!(!Rc::ptr_eq(&s6, &s7));
            assert_eq!(s7.view.records.len(), 1);
            assert_fresh(&mail, &s7);

            // 5. collapsed_months (direct mutation without bumping rev)
            mail.receipts.search_query.clear();
            let s8 = mail.receipts_snapshot();
            let dec = YearMonth::new(2026, 12).unwrap();
            mail.receipts.collapsed_months.insert(dec);
            let s9 = mail.receipts_snapshot();
            assert!(!Rc::ptr_eq(&s8, &s9));
            assert!(s9.view.months.iter().find(|m| m.month == dec).unwrap().collapsed);
            assert!(s9.drawn.keys.len() < s8.drawn.keys.len());
            assert_fresh(&mail, &s9);

            // 6. rev bump via public setter
            mail.receipts.toggle_month(dec);
            let s10 = mail.receipts_snapshot();
            assert!(!Rc::ptr_eq(&s9, &s10));
            assert!(!s10.view.months.iter().find(|m| m.month == dec).unwrap().collapsed);
            assert_fresh(&mail, &s10);
        }

        fn utc_at(year: i64, month: u32, day: u32, hour: i64, min: i64) -> i64 {
            days_from_civil(year, month, day) * DAY_MS + hour * 3_600_000 + min * 60_000
        }

        #[test]
        fn cache_invalidates_on_midnight_and_month_end() {
            // 2026-11-30 23:55 UTC (still November)
            let before_midnight = LocalClock::new(utc_at(2026, 11, 30, 23, 55), 0);
            let mut mail = records_mail(sample_records_fixture(), before_midnight);
            mail.receipts.set_period(PeriodFilter::ThisMonth);

            let s0 = mail.receipts_snapshot();
            assert_eq!(s0.view.current_month, YearMonth::new(2026, 11).unwrap());
            assert_fresh(&mail, &s0);

            // Cross midnight AND month's end -> 2026-12-01 00:05 UTC (now December).
            mail.clock = LocalClock::new(utc_at(2026, 12, 1, 0, 5), 0);
            let s1 = mail.receipts_snapshot();
            assert!(!Rc::ptr_eq(&s0, &s1));
            assert_eq!(s1.view.current_month, YearMonth::new(2026, 12).unwrap());
            assert_ne!(s0.drawn.keys, s1.drawn.keys);
            assert_fresh(&mail, &s1);

            // Cross plain midnight inside December (2026-12-01 -> 2026-12-02).
            mail.clock = LocalClock::new(utc_at(2026, 12, 2, 0, 5), 0);
            let s2 = mail.receipts_snapshot();
            assert!(!Rc::ptr_eq(&s1, &s2), "passing midnight must invalidate even inside the same month");
            assert_fresh(&mail, &s2);
        }

        #[test]
        fn cache_invalidates_on_timezone_change_even_when_today_is_unchanged() {
            // Receipt dated 2026-11-30 23:30 UTC: in UTC it's 2026-11; in UTC+02:00 it's 2026-12.
            // Meanwhile `now` is 2026-12-10 12:00 UTC, so `clock.today()` is identical in both zones!
            let boundary_ms = utc_at(2026, 11, 30, 23, 30);
            let now_ms = utc_at(2026, 12, 10, 12, 0);
            let rows = vec![make_summary(
                "tz-boundary",
                "Cloudhost",
                Some("billing@cloudhost.example"),
                "Invoice #INV-TZ",
                "Amount paid: $20.00",
                boundary_ms,
            )];

            let mut mail = records_mail(rows, LocalClock::new(now_ms, 0));
            let s_utc = mail.receipts_snapshot();
            assert_eq!(s_utc.view.records[0].month, YearMonth::new(2026, 11).unwrap());
            assert_eq!(s_utc.view.records[0].date_iso, "2026-11-30");

            // Shift fixed timezone to UTC+02:00 while keeping `clock.today()` identical.
            let plus2 = LocalClock::new(now_ms, 2 * 3600);
            assert_eq!(mail.clock.today(), plus2.today(), "precondition: today() unchanged");
            mail.clock = plus2;
            let s_plus2 = mail.receipts_snapshot();
            assert!(!Rc::ptr_eq(&s_utc, &s_plus2), "fixed timezone offset change must invalidate");
            assert_eq!(s_plus2.view.records[0].month, YearMonth::new(2026, 12).unwrap());
            assert_eq!(s_plus2.view.records[0].date_iso, "2026-12-01");
            assert_fresh(&mail, &s_plus2);

            // Switch from Zone::Fixed to Zone::System and bump `time::generation()` without
            // mutating the process-global timezone to a different zone (so parallel tests that
            // format times in the host zone, such as `app::quiet_rounds`, are never disturbed).
            mail.clock = LocalClock::system(now_ms);
            let s_sys_0 = mail.receipts_snapshot();
            assert!(!Rc::ptr_eq(&s_plus2, &s_sys_0), "switching Fixed -> System clock must invalidate");
            assert_fresh(&mail, &s_sys_0);

            inbox_core::time::set_zone(inbox_core::time::zone());
            let s_sys_1 = mail.receipts_snapshot();
            assert!(!Rc::ptr_eq(&s_sys_0, &s_sys_1), "system zone generation bump must invalidate");
            assert_ne!(s_sys_0.stamp_hash, s_sys_1.stamp_hash, "stamp_hash reflects new time generation");
            assert_eq!(
                (&s_sys_0.summaries, &s_sys_0.view, &s_sys_0.drawn, &s_sys_0.rows, &s_sys_0.row_keys),
                (&s_sys_1.summaries, &s_sys_1.view, &s_sys_1.drawn, &s_sys_1.rows, &s_sys_1.row_keys),
                "unchanged zone must recompute identical view"
            );
            assert_fresh(&mail, &s_sys_1);
        }

        #[test]
        fn cache_invalidates_through_real_mail_actions() {
            let clock = fixed_clock(2026, 12, 17);
            let mut page = full_directory();
            let may = &mut page.accounts[0].write_rights;
            may.read = true;
            may.star = true;
            may.archive = Some("b-archive".into());
            may.trash = Some("b-trash".into());
            let mut mail = mail_with(page);
            mail.route.scope = crate::mail::dir::bucket_scope(inbox_api::SidebarBucket::ReceiptsRecords);
            mail.clock = clock;

            let initial = sample_records_fixture();
            let total_with_more = initial.len() + 1;
            let count = Count { total: total_with_more, unread: initial.iter().filter(|r| r.facts.unread).count() };
            let page1 = ListPage {
                revision: 1,
                epoch: mail.epoch(),
                title: "Receipts & Records".to_owned(),
                rows_total: total_with_more,
                first_ordinal: 0,
                first_conversation: 0,
                rows: initial.iter().cloned().map(Row::Thread).collect(),
                next: Some(format!("offset:{}", initial.len())),
                count: count.clone(),
                tabs: Vec::new(),
                sections: Vec::new(),
                active_tab: None,
                clock,
            };
            // Land page 1 through the real `Mail::answer` path.
            let round = mail.round;
            let q1 = mail.query(None, None, 64);
            mail.load = Some(crate::mail::Load { kind: crate::mail::LoadKind::Replace, round });
            let _ = mail.answer(crate::mail::Req::View { round, query: q1 }, Ok(inbox_api::Answer::View(page1)), 1.0);

            let s0 = mail.receipts_snapshot();
            assert_eq!(s0.view.records.len(), initial.len());
            let target_key = s0.drawn.keys[0].clone();
            let _ = mail.step(Event::Point(Item::Thread(target_key.clone())), 1.5);

            // 1. Star through `Event::ToggleStar` (no manual `list.version` bump).
            let was_starred = s0.summaries.iter().find(|s| s.key == target_key).unwrap().facts.starred;
            let _ = mail.step(Event::ToggleStar, 2.0);
            let s_star = mail.receipts_snapshot();
            assert!(!Rc::ptr_eq(&s0, &s_star), "Event::ToggleStar must invalidate");
            assert_eq!(s_star.summaries.iter().find(|s| s.key == target_key).unwrap().facts.starred, !was_starred);
            assert_fresh(&mail, &s_star);

            // 2. Read/unread through `Event::ToggleRead`.
            let was_unread = s_star.view.record_by_key(&target_key).unwrap().unread;
            let _ = mail.step(Event::ToggleRead, 3.0);
            let s_read = mail.receipts_snapshot();
            assert!(!Rc::ptr_eq(&s_star, &s_read), "Event::ToggleRead must invalidate");
            assert_eq!(s_read.view.record_by_key(&target_key).unwrap().unread, !was_unread);
            assert_fresh(&mail, &s_read);

            // 3. Done (`Event::Archive`) keeps the record in Receipts, then Delete + Undo removes and restores it.
            let _ = mail.step(Event::Archive, 4.0);
            let s_done = mail.receipts_snapshot();
            assert!(s_done.drawn.has(&target_key), "Done keeps a receipt in Receipts");
            assert_fresh(&mail, &s_done);

            let _ = mail.step(Event::Delete, 5.0);
            let s_del = mail.receipts_snapshot();
            assert!(!Rc::ptr_eq(&s_done, &s_del), "Event::Delete must invalidate");
            assert!(!s_del.drawn.has(&target_key), "deleted receipt must leave snapshot");
            assert_fresh(&mail, &s_del);

            let _ = mail.step(Event::Undo, 6.0);
            let s_undo = mail.receipts_snapshot();
            assert!(!Rc::ptr_eq(&s_del, &s_undo), "Event::Undo must invalidate");
            assert!(s_undo.drawn.has(&target_key), "Undo must put deleted receipt back");
            assert_fresh(&mail, &s_undo);

            // 4. A further page arriving through `Mail::answer` (`accept_page` -> `List::place`).
            let extra = make_summary(
                "rec-page-2",
                "Trackline",
                Some("billing@trackline.example"),
                "Invoice #TRK-2044",
                "Total paid: $24.00",
                utc_ms(2026, 12, 11),
            );
            let page2 = ListPage {
                revision: 1,
                epoch: mail.epoch(),
                title: "Receipts & Records".to_owned(),
                rows_total: total_with_more,
                first_ordinal: initial.len(),
                first_conversation: initial.len(),
                rows: vec![Row::Thread(extra.clone())],
                next: None,
                count: count.clone(),
                tabs: Vec::new(),
                sections: Vec::new(),
                active_tab: None,
                clock,
            };
            let q2 = mail.query(Some(format!("offset:{}", initial.len())), Some(1), 100);
            let _ = mail.answer(crate::mail::Req::View { round: mail.round, query: q2 }, Ok(inbox_api::Answer::View(page2)), 7.0);
            let s_page2 = mail.receipts_snapshot();
            assert!(!Rc::ptr_eq(&s_undo, &s_page2), "appended page must invalidate");
            assert!(s_page2.drawn.has(&extra.key), "page 2 receipt must appear in snapshot");
            assert_fresh(&mail, &s_page2);

            // 5. A sorting result (`triage_updated` + refreshed page with updated classification).
            mail.triage_updated(mail.ai.triage_rev + 1, vec![extra.key.clone()]);
            let s_triage = mail.receipts_snapshot();
            assert!(!Rc::ptr_eq(&s_page2, &s_triage), "triage_updated must invalidate");
            assert_fresh(&mail, &s_triage);

            let mut reclassified = initial.clone();
            let mut moved = extra.clone();
            moved.facts.subject = "Signed NDA agreement".to_owned();
            moved.facts.preview = "Executed Signform contract".to_owned();
            reclassified.push(moved);
            let refreshed = ListPage {
                revision: 2,
                epoch: mail.epoch(),
                title: "Receipts & Records".to_owned(),
                rows_total: reclassified.len(),
                first_ordinal: 0,
                first_conversation: 0,
                rows: reclassified.into_iter().map(Row::Thread).collect(),
                next: None,
                count,
                tabs: Vec::new(),
                sections: Vec::new(),
                active_tab: None,
                clock,
            };
            let q_ref = mail.query(None, None, 100);
            let round = mail.round;
            mail.load = Some(crate::mail::Load { kind: crate::mail::LoadKind::Buffer, round });
            let _ = mail.answer(crate::mail::Req::View { round, query: q_ref }, Ok(inbox_api::Answer::View(refreshed)), 8.0);
            let s_sorted = mail.receipts_snapshot();
            assert!(!Rc::ptr_eq(&s_triage, &s_sorted), "refreshed page after sorting must invalidate");
            assert_eq!(s_sorted.view.record_by_key(&extra.key).unwrap().category, ReceiptCategory::TaxLegal);
            assert_fresh(&mail, &s_sorted);
        }

        #[test]
        fn cache_matches_fresh_build_across_random_mixed_mailboxes() {
            // Deterministic LCG covering two accounts, empty lists, deletions, unusual dates,
            // triage edits, filters, periods, grouping, search, collapsed months, timezones, and sent_files.
            let mut seed: u64 = 0x5EED_CAFE_1234_5678;
            let mut next = || -> u64 {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                seed >> 16
            };

            let accounts = ["acct-work", "acct-personal"];
            let unusual_dates = [
                utc_at(1969, 12, 31, 23, 0),
                utc_at(2024, 2, 29, 12, 0),
                utc_at(2026, 11, 30, 23, 45),
                utc_at(2026, 12, 1, 0, 15),
                utc_at(2026, 12, 31, 23, 30),
                utc_at(2027, 1, 1, 0, 30),
            ];
            let templates = [
                ("Cloudhost", "billing@cloudhost.example", "Invoice #INV-1", "Amount due: $20.00"),
                ("Northshop", "orders@northshop.example", "Order #112-991", "Order total: $49.95"),
                ("Harbor Air", "receipts@harborair.example", "Flight confirmation XK94", "Total paid: $380.00"),
                ("Signform", "docs@signform.example", "Signed NDA agreement", "Executed contract"),
                ("City Library", "info@library.example", "Membership record", "Archived record"),
            ];

            let mut mail = records_mail(Vec::new(), fixed_clock(2026, 12, 17));
            // Empty mailbox first.
            let empty_snap = mail.receipts_snapshot();
            assert!(empty_snap.view.records.is_empty());
            assert_fresh(&mail, &empty_snap);

            for step in 0..40usize {
                match next() % 9 {
                    0 => {
                        // Add a receipt on one of two accounts with an unusual date.
                        let acct = accounts[(next() as usize) % accounts.len()];
                        let (sender, addr, subj, prev) = templates[(next() as usize) % templates.len()];
                        let date = unusual_dates[(next() as usize) % unusual_dates.len()];
                        let mut s = make_summary(
                            &format!("r-{step}-{}", next() % 97),
                            sender,
                            Some(addr),
                            subj,
                            prev,
                            date,
                        );
                        s.key = Key::new(acct, &s.key.id);
                        s.facts.account = acct.to_owned();
                        mail.list.held.push(Row::Thread(s));
                        mail.list.total = mail.list.held.len();
                        mail.list.publish_keys();
                    }
                    1 => {
                        // Delete a random receipt (or clear all to test empty transition).
                        if !mail.list.held.is_empty() {
                            if next() % 5 == 0 {
                                mail.list.held.clear();
                            } else {
                                let idx = (next() as usize) % mail.list.held.len();
                                mail.list.held.remove(idx);
                            }
                            mail.list.total = mail.list.held.len();
                            mail.list.publish_keys();
                        }
                    }
                    2 => {
                        let f = ReceiptFilter::ALL[(next() as usize) % ReceiptFilter::ALL.len()];
                        mail.receipts.set_filter(f);
                    }
                    3 => {
                        let periods = [
                            PeriodFilter::AllTime,
                            PeriodFilter::ThisMonth,
                            PeriodFilter::LastMonth,
                            PeriodFilter::Year(2026),
                        ];
                        mail.receipts.set_period(periods[(next() as usize) % periods.len()]);
                    }
                    4 => {
                        let qs = ["", "cloudhost", "harbor", "order", "usd", "nonexistent"];
                        mail.receipts.set_search_query(qs[(next() as usize) % qs.len()]);
                    }
                    5 => {
                        let ym = YearMonth::new(2026, ((next() % 12) + 1) as u8).unwrap();
                        mail.receipts.toggle_month(ym);
                    }
                    6 => {
                        // Shift clock & timezone offset.
                        let offsets = [-10 * 3600, -5 * 3600, 0, 2 * 3600, 13 * 3600];
                        let off = offsets[(next() as usize) % offsets.len()];
                        let now = unusual_dates[(next() as usize) % unusual_dates.len()];
                        mail.clock = LocalClock::new(now, off);
                    }
                    7 => {
                        // Mark a random receipt in sent_files.
                        if let Some(Row::Thread(s)) = mail.list.held.first() {
                            let k = s.key.clone();
                            mail.set_sent_files(vec![k]);
                        } else {
                            mail.set_sent_files(Vec::new());
                        }
                    }
                    _ => {
                        // Hover/cursor movement: cache must stay valid and equal to fresh.
                        let _ = mail.step(Event::Move(1), step as f64);
                    }
                }
                let snap = mail.receipts_snapshot();
                assert_fresh(&mail, &snap);
                // Second read immediately hits cache (and exercises debug_assert_eq!).
                let snap2 = mail.receipts_snapshot();
                assert!(Rc::ptr_eq(&snap, &snap2));
            }
        }
    }

    #[test]
    fn strict_single_rule_governs_row_month_total_and_csv_alike() {
        let clock = fixed_clock(2026, 12, 17);
        let dec = utc_ms(2026, 12, 14);

        // 1. Credit limit, "from $5/mo", tip-only -> never shown.
        let credit_limit = make_summary(
            "r-limit",
            "Harbor Card",
            Some("statements@harborcard.example"),
            "Monthly statement ready",
            "Previous balance $200.00. Credit limit $5,000.00.",
            dec,
        );
        let promo_from = make_summary(
            "r-from",
            "Cloud Host",
            Some("hello@cloudhost.example"),
            "Upgrade your workspace",
            "Plans from $5/mo for teams.",
            dec,
        );
        let tip_only = make_summary(
            "r-tip",
            "Harbor Bistro",
            Some("receipts@bistro.example"),
            "Your dining receipt",
            "Subtotal $48.00, Tip $7.50.",
            dec,
        );
        // "No refund. Total charged $40.00" -> positive charge, NOT a refund.
        let no_refund = make_summary(
            "r-norefund",
            "Fieldnote Supply",
            Some("orders@fieldnote.example"),
            "Order receipt #401",
            "No refund. Total charged $40.00.",
            dec,
        );
        // Contradicting visible summary: preview says Total £12.60, short_summary says £9.50 paid -> None everywhere!
        let mut mismatch = make_summary(
            "r-mismatch",
            "Harbor Coffee",
            Some("receipts@harborcoffee.example"),
            "Your Harbor Coffee receipt",
            "Latte £9.50. Pastry £3.10. Order total: £12.60.",
            dec,
        );
        mismatch.triage = Some(inbox_api::ThreadTriageRow {
            state: inbox_api::TriageState::Ready,
            bucket: inbox_api::SidebarBucket::ReceiptsRecords,
            short_summary: Some("Harbor Coffee: £9.50 paid.".into()),
            decided_by: inbox_api::DecidedBy::Decisions,
            ..inbox_api::ThreadTriageRow::default()
        });
        // Impostor, warning, and "call us to cancel" scam -> None everywhere!
        let mut impostor = make_summary(
            "r-imp",
            "Billing Desk",
            Some("billing@paypa1.example"),
            "Receipt: $499.99 paid",
            "Total charged: $499.99.",
            dec,
        );
        impostor.impostor = Some(inbox_api::Impostor::Lookalike {
            domain: "paypa1.example".into(),
            like: "paypal.example".into(),
        });
        let mut warned = make_summary(
            "r-warn",
            "Billing Desk",
            Some("billing@example.test"),
            "Receipt: $320.00 paid",
            "Total charged: $320.00.",
            dec,
        );
        warned.warning = Some("Unverified sender".into());
        let phone_scam = make_summary(
            "r-scam",
            "Support",
            Some("orders@techdesk.example"),
            "Receipt: $499.99 paid",
            "Total charged: $499.99. If you did not authorize this charge call 1-800-555-0199.",
            dec,
        );

        let rows = vec![
            credit_limit,
            promo_from,
            tip_only,
            no_refund,
            mismatch,
            impostor,
            warned,
            phone_scam,
        ];
        let view = ReceiptsView::build(&rows, &ReceiptsState::default(), &clock);

        // Only `r-norefund` (+$40.00) is sure; all 7 others are None across row, month total, and CSV.
        assert_eq!(view.totals_display(), "$40.00");
        assert_eq!(view.months.len(), 1);
        assert_eq!(view.months[0].totals_display(), "$40.00");
        assert_eq!(view.months[0].missing_amount_count, 7);
        assert_eq!(without_amount_label(view.months[0].missing_amount_count).as_deref(), Some("7 without an amount"));

        for rec in &view.records {
            if rec.key.id == "r-norefund" {
                let amt = rec.amount.as_ref().expect("r-norefund must have +$40.00");
                assert_eq!(amt.format_display(), "$40.00");
                assert!(!amt.is_refund);
                assert!(!rec.is_refund);
            } else {
                assert_eq!(rec.amount, None, "unsure/scam/mismatched record {} must have None", rec.key.id);
            }
        }

        let csv = build_csv(&view.records, ReceiptFilter::All, PeriodFilter::AllTime, view.current_month);
        assert!(csv.content.contains(",40.00,USD,false,"), "CSV must include r-norefund: {}", csv.content);
        for line in csv.content.lines().skip(1) {
            let cols: Vec<&str> = line.split(',').collect();
            let thread_id = cols.last().copied().unwrap_or("");
            if thread_id == "r-norefund" {
                assert_eq!((cols[4], cols[5]), ("40.00", "USD"));
            } else {
                assert_eq!(
                    (cols[4], cols[5]),
                    ("", ""),
                    "CSV Amount/Currency must be empty for unsure/scam/mismatched {thread_id}: {line}"
                );
            }
        }
    }

    #[test]
    fn changing_one_of_1000_receipts_reads_glance_only_once() {
        let clock = fixed_clock(2026, 12, 17);
        let base_ms = utc_ms(2026, 12, 14);
        let mut rows: Vec<Summary> = (0..1_000)
            .map(|i| {
                make_summary(
                    &format!("perf-rec-{i:04}"),
                    "Pagewell",
                    Some("billing@pagewell.example"),
                    &format!("Order {i} confirmed"),
                    &format!("Order total: £{}.00.", 10 + (i % 50)),
                    base_ms - (i as i64) * 60_000,
                )
            })
            .collect();

        RECEIPT_GLANCE_CACHE.with(|c| c.borrow_mut().clear());
        RECEIPT_GLANCE_READS.with(|c| c.set(0));
        let v1 = ReceiptsView::build(&rows, &ReceiptsState::default(), &clock);
        assert_eq!(v1.records.len(), 1_000);
        assert_eq!(RECEIPT_GLANCE_READS.with(|c| c.get()), 1_000);

        // Mutate just 1 of the 1,000 receipts and rebuild: `glance::read` must run exactly ONCE.
        rows[500].facts.preview = "Order total: £99.00.".into();
        RECEIPT_GLANCE_READS.with(|c| c.set(0));
        let v2 = ReceiptsView::build(&rows, &ReceiptsState::default(), &clock);
        assert_eq!(v2.records.len(), 1_000);
        assert_eq!(RECEIPT_GLANCE_READS.with(|c| c.get()), 1);
        assert_eq!(
            v2.record_by_key(&rows[500].key)
                .and_then(|r| r.amount.as_ref())
                .map(MoneyAmount::format_display)
                .as_deref(),
            Some("£99.00")
        );
    }

    #[test]
    fn strict_allow_list_rejects_ambiguous_and_non_receipt_amounts() {
        let clock = fixed_clock(2026, 12, 17);
        let dec = utc_ms(2026, 12, 14);
        let decide = |s: &Summary, detail: Option<&ThreadTriage>, ctx: &AmountContext| -> Option<String> {
            ReceiptRecord::from_summary_with_context(0, s, detail, &clock, ctx)
                .amount
                .map(|a| a.format_display())
        };
        let open_ctx = AmountContext::default();

        // --- Rule 3: Bank, credit card, and gift card statements/balances -> None ---
        for (id, sender, from, subj, prev) in [
            ("b1", "Kestrel Bank", "statements@kestrelbank.example", "Your December bank statement", "Ending balance: $14,820.50"),
            ("b2", "Harbor Card", "billing@harborcard.example", "Your December statement", "Statement balance: $1,240.00. Enrolled in AutoPay."),
            ("b3", "Pinecone Books", "orders@pinecone.example", "Your gift card receipt", "New balance: $42.50"),
            ("b4", "Hoshikaze", "billing@hoshikaze.example", "Monthly account statement summary", "Statement total: ¥48,200 (Account balance 48200)."),
            ("b5", "First Bank", "alerts@firstbank.example", "Your December statement", "Sign in to pay your balance of $1,420.00."),
            ("b6", "Card Desk", "cards@issuer.example", "Your monthly statement is ready", "Minimum payment: $35.00. Available credit: $4,200.00."),
            ("b7", "Retail Co", "cards@retail.example", "Gift card reloaded", "Total: $50.00. Gift card balance: $75.00."),
            ("b8", "Vault Bank", "notice@vaultbank.example", "Checking account update", "Total: $3,200.00. Closing balance: $3,200.00."),
        ] {
            let s = make_summary(id, sender, Some(from), subj, prev, dec);
            assert_eq!(decide(&s, None, &open_ctx), None, "statement/balance {id} must be None");
        }

        // --- Rule 1 & 2: Any word between label and money, $0.00, two different totals -> None ---
        for (id, subj, prev) in [
            ("w1", "Your order confirmation", "Total savings: $25.00"),
            ("w2", "Your order confirmation", "Total tip: $7.50"),
            ("w3", "Your order confirmation", "Total tax: $4.20"),
            ("w4", "Your order confirmation", "Total credit limit: $5,000.00"),
            ("w5", "Your order confirmation", "Total items: 2. Save $10"),
            ("w6", "Your order confirmation", "Total discount: $15.00"),
            ("w7", "Your order confirmation", "Subtotal: $48.00"),
            ("w8", "Invoice #ST-104", "Amount paid $0.00\nDeposit $10.00"),
            ("w9", "Invoice #ST-105", "Amount paid: $0.00"),
            ("w10", "Order #501", "Order total: $40.00. Total charged: $50.00."),
            ("w11", "Order #502", "Estimated total: $65.00"),
            ("w12", "Order #503", "Reward total: $12.00"),
            ("w13", "Order #504", "Minimum payment: $25.00"),
            ("w14", "Order #505", "Previous total: $88.00"),
        ] {
            let s = make_summary(id, "Shop", Some("orders@shop.example"), subj, prev, dec);
            assert_eq!(decide(&s, None, &open_ctx), None, "disallowed/ambiguous {id} must be None");
        }

        // --- Rule 4: Space-thousands only before .dd/,dd or trailing currency ---
        let pct = make_summary("sp1", "Shop", Some("orders@shop.example"), "Order receipt", "Total: $15 100% paid", dec);
        assert_eq!(decide(&pct, None, &open_ctx).as_deref(), Some("$15.00"));
        let addr = make_summary("sp2", "Shop", Some("orders@shop.example"), "Order receipt", "Order total: $12 345 Main St", dec);
        assert_eq!(decide(&addr, None, &open_ctx).as_deref(), Some("$12.00"));
        let pts = make_summary("sp3", "Shop", Some("orders@shop.example"), "Order receipt", "Total paid: $20 500 points", dec);
        assert_eq!(decide(&pts, None, &open_ctx).as_deref(), Some("$20.00"));
        let mut pct_conflict = make_summary("sp4", "Harbor", Some("orders@harbor.example"), "Receipt", "Total: £12.60", dec);
        pct_conflict.triage = Some(inbox_api::ThreadTriageRow {
            state: inbox_api::TriageState::Ready,
            bucket: inbox_api::SidebarBucket::ReceiptsRecords,
            short_summary: Some("Harbor Coffee: £9.50 100% paid".into()),
            decided_by: inbox_api::DecidedBy::Decisions,
            ..inbox_api::ThreadTriageRow::default()
        });
        assert_eq!(decide(&pct_conflict, None, &open_ctx), None);
        // Real European/Swiss space-thousands still parse accurately:
        let eu_dec = make_summary("sp5", "Atelier", Some("orders@atelier.example"), "Facture", "Montant total: 1 234,56 €", dec);
        assert_eq!(decide(&eu_dec, None, &open_ctx).as_deref(), Some("€1,234.56"));
        let eu_cur = make_summary("sp6", "Atelier", Some("orders@atelier.example"), "Rechnung", "Gesamtbetrag: 1 250 EUR", dec);
        assert_eq!(decide(&eu_cur, None, &open_ctx).as_deref(), Some("€1,250.00"));

        // --- Rule 5: Subject is ALWAYS compared (hidden or post-strip) ---
        let mut post_strip = make_summary("sub1", "Harbor", Some("orders@harbor.example"), "Order receipt paid £9.50", "Total: £12.60", dec);
        post_strip.triage = Some(inbox_api::ThreadTriageRow {
            state: inbox_api::TriageState::Ready,
            bucket: inbox_api::SidebarBucket::ReceiptsRecords,
            short_summary: Some("Order receipt: £12.60 paid.".into()),
            decided_by: inbox_api::DecidedBy::Decisions,
            ..inbox_api::ThreadTriageRow::default()
        });
        assert_eq!(decide(&post_strip, None, &open_ctx), None);

        let mut vo_sub = make_summary("sub2", "Harbor", Some("orders@harbor.example"), "Harbor Coffee receipt: £9.50 paid", "Total: £12.60", dec);
        vo_sub.triage = Some(inbox_api::ThreadTriageRow {
            state: inbox_api::TriageState::Ready,
            bucket: inbox_api::SidebarBucket::ReceiptsRecords,
            short_summary: Some("Harbor Coffee receipt paid".into()),
            decided_by: inbox_api::DecidedBy::Decisions,
            ..inbox_api::ThreadTriageRow::default()
        });
        assert_eq!(decide(&vo_sub, None, &open_ctx), None);

        // --- Rule 2: Refund / charge polarity purity ---
        let no_ref = make_summary("pol1", "Fieldnote", Some("orders@fieldnote.example"), "Final sale (no refund) — Order #401", "Total charged: $40.00", dec);
        assert_eq!(decide(&no_ref, None, &open_ctx).as_deref(), Some("$40.00"));

        let mixed = make_summary("pol2", "Shop", Some("orders@shop.example"), "Order #882 return", "Total paid: $45.00 has been refunded", dec);
        assert_eq!(decide(&mixed, None, &open_ctx), None);

        let partial_two = make_summary("pol3", "Shop", Some("orders@shop.example"), "Partial refund for order #401", "Order total: $120.00. Refund issued: $25.00", dec);
        assert_eq!(decide(&partial_two, None, &open_ctx), None);

        let mut partial_orig = make_summary("pol4", "Shop", Some("orders@shop.example"), "Partial refund for order #401", "Original order total: $120.00. Refund issued: $25.00", dec);
        partial_orig.triage = Some(inbox_api::ThreadTriageRow {
            state: inbox_api::TriageState::Ready,
            bucket: inbox_api::SidebarBucket::ReceiptsRecords,
            short_summary: Some("Partial refund issued for order #401".into()),
            decided_by: inbox_api::DecidedBy::Decisions,
            ..inbox_api::ThreadTriageRow::default()
        });
        // Never -$120.00! (Gets -$25.00 cleanly.)
        assert_eq!(decide(&partial_orig, None, &open_ctx).as_deref(), Some("-$25.00"));

        // --- Rule 6: User's own reply, first-time shop, unscreened, impostor, and warned ---
        let mut own_reply = make_summary("me1", "me", Some("me@example.com"), "Order #401 receipt", "I think the total should be $100.00", dec);
        own_reply.people = vec![inbox_api::Participant { name: "Me".into(), address: Some("me@example.com".into()), me: true, sender: true }];
        assert_eq!(decide(&own_reply, None, &open_ctx), None);

        let mut own_addr_ctx = AmountContext::default();
        own_addr_ctx.own_addresses.insert("jordan@me.example".into());
        let own_reply_2 = make_summary("me2", "Jordan", Some("jordan@me.example"), "Order #401 receipt", "Total: $100.00", dec);
        assert_eq!(decide(&own_reply_2, None, &own_addr_ctx), None);

        // A shop seen for the first time (single receipt, never emailed before) gets its amount
        // under the same rule as demo mail.
        let first_shop = make_summary("tr1", "First-Time Roasters", Some("receipts@firstroasters.example"), "Order receipt #1001", "Total paid: $50.00", dec);
        assert_eq!(decide(&first_shop, None, &open_ctx).as_deref(), Some("$50.00"));

        // The same email held in Screener (unscreened), flagged as an impostor, or carrying a
        // warning gets no amount.
        let mut screened_ctx = AmountContext::default();
        screened_ctx.unscreened_senders.insert("receipts@firstroasters.example".into());
        assert_eq!(decide(&first_shop, None, &screened_ctx), None, "unscreened sender must be None");

        let mut lookalike_shop = first_shop.clone();
        lookalike_shop.impostor = Some(inbox_api::Impostor::Lookalike {
            domain: "firstroast3rs.example".into(),
            like: "firstroasters.example".into(),
        });
        assert_eq!(decide(&lookalike_shop, None, &open_ctx), None, "impostor lookalike must be None");

        let mut unverified_shop = first_shop.clone();
        unverified_shop.impostor = Some(inbox_api::Impostor::Unverified {
            domain: "firstroasters.example".into(),
            money: true,
        });
        assert_eq!(decide(&unverified_shop, None, &open_ctx), None, "impostor unverified must be None");

        let mut warned_shop = first_shop.clone();
        warned_shop.warning = Some("Name also used by other.example".into());
        assert_eq!(decide(&warned_shop, None, &open_ctx), None, "warned sender must be None");

        // --- Ordinary non-receipt emails that must never produce wrong amounts ---
        // 1. Hotel booking with refund policy must NEVER flip to -$120.00.
        let mut hotel_policy = make_summary(
            "n3-1",
            "Harbor Stay",
            Some("reservations@harborstay.example"),
            "Your booking #8821 is confirmed",
            "Thanks for booking! Total: $120.00. Free cancellation for a full refund up to 24 hours before check-in.",
            dec,
        );
        hotel_policy.triage = Some(inbox_api::ThreadTriageRow {
            state: inbox_api::TriageState::Ready,
            bucket: inbox_api::SidebarBucket::ReceiptsRecords,
            short_summary: Some("Harbor Stay booking #8821 confirmed for $120.00.".into()),
            decided_by: inbox_api::DecidedBy::Decisions,
            ..inbox_api::ThreadTriageRow::default()
        });
        assert_eq!(decide(&hotel_policy, None, &open_ctx), None, "hotel refund policy must never flip to -$120.00");

        let hotel_full_refund = make_summary(
            "n3-1b",
            "Harbor Stay",
            Some("reservations@harborstay.example"),
            "Your booking #8822 is confirmed",
            "Free cancellation for a full refund of $120.00 up to 24 hours before check-in.",
            dec,
        );
        assert_eq!(decide(&hotel_full_refund, None, &open_ctx), None, "bare 'full refund of $120' must never become -$120.00");

        // 2. Credit-card payments & non-bank statements must be None (no bare "payment").
        let card_pay = make_summary(
            "n3-2a",
            "Oak Bank Card",
            Some("billing@oakbank.example"),
            "We received your payment",
            "Thank you for your payment of $2,415.80 for your Platinum Card ending in 3001. AutoPay posted Dec 15.",
            dec,
        );
        assert_eq!(decide(&card_pay, None, &open_ctx), None, "card payment must be None");

        let bank_stmt = make_summary(
            "n3-2b",
            "Kestrel Bank",
            Some("no-reply@alerts.kestrelbank.example"),
            "Your December statement is ready",
            "Payment due: $2,415.80 on Jan 10.",
            dec,
        );
        assert_eq!(decide(&bank_stmt, None, &open_ctx), None, "card statement must be None");

        let generic_stmt = make_summary(
            "n3-2c",
            "Acme Utilities",
            Some("billing@acmeutil.example"),
            "Your December statement is ready",
            "Amount due: $96.21.",
            dec,
        );
        assert_eq!(decide(&generic_stmt, None, &open_ctx), None, "anything called a statement must be None");

        // 3. Failed/declined payments & canceled/not-charged orders must be None.
        let failed_pay = make_summary(
            "n3-3a",
            "Acme Cloud",
            Some("billing@acmecloud.example"),
            "Action required: Your payment failed",
            "We could not process your payment of $29.00 for Pro Plan because your card ending in 4242 expired.",
            dec,
        );
        assert_eq!(decide(&failed_pay, None, &open_ctx), None, "failed payment must be None");

        let canceled_order = make_summary(
            "n3-3b",
            "Maple Goods",
            Some("orders@maplegoods.example"),
            "Order #4821 canceled",
            "Order total: $189.00. You were not charged.",
            dec,
        );
        assert_eq!(decide(&canceled_order, None, &open_ctx), None, "canceled/not-charged order must be None");

        let declined_order = make_summary(
            "n3-3c",
            "Acme Cloud",
            Some("billing@acmecloud.example"),
            "Card declined for invoice #11",
            "Total due: $49.00. Your card was declined.",
            dec,
        );
        assert_eq!(decide(&declined_order, None, &open_ctx), None, "declined payment must be None");

        let voided_invoice = make_summary(
            "n3-3d",
            "Acme Cloud",
            Some("billing@acmecloud.example"),
            "Invoice #12 voided",
            "Invoice total: $49.00 has been voided.",
            dec,
        );
        assert_eq!(decide(&voided_invoice, None, &open_ctx), None, "voided invoice must be None");

        // 4. "Item total", "You saved a total of", "Est. total", and "$0.00 paid beside another total" -> None.
        let mut market_item = make_summary(
            "n3-4a",
            "Harbor Market",
            Some("orders@harbormarket.example"),
            "Your Harbor Market order #3481920411",
            "Thanks for your order! Item total: $48.00. Shipping: $9.50. Tax: $4.32. Estimated delivery Dec 22.",
            dec,
        );
        market_item.triage = Some(inbox_api::ThreadTriageRow {
            state: inbox_api::TriageState::Ready,
            bucket: inbox_api::SidebarBucket::ReceiptsRecords,
            short_summary: Some("Harbor Market order #3481920411 confirmed.".into()),
            decided_by: inbox_api::DecidedBy::Decisions,
            ..inbox_api::ThreadTriageRow::default()
        });
        assert_eq!(decide(&market_item, None, &open_ctx), None, "Item total must be None");

        let saved_total = make_summary(
            "n3-4b",
            "Shop",
            Some("orders@shop.example"),
            "Order confirmed",
            "You saved a total of $12.50 on your order today!",
            dec,
        );
        assert_eq!(decide(&saved_total, None, &open_ctx), None, "'saved a total of' must be None");

        let est_dot_total = make_summary(
            "n3-4c",
            "Shop",
            Some("orders@shop.example"),
            "Order confirmed",
            "Est. total: $65.00",
            dec,
        );
        assert_eq!(decide(&est_dot_total, None, &open_ctx), None, "'Est. total' must be None");

        let zero_paid_beside_total = make_summary(
            "n3-4d",
            "Shop",
            Some("orders@shop.example"),
            "Order #510 confirmed",
            "Order total: $49.00. Coupon: -$49.00. Total paid: $0.00.",
            dec,
        );
        assert_eq!(decide(&zero_paid_beside_total, None, &open_ctx), None, "Total paid $0.00 beside Order total must be None");

        // 5. Parenthetical positive total must NEVER become a negative refund.
        let mut paren_total = make_summary(
            "n3-5",
            "Maple Roasters",
            Some("orders@mapleroasters.example"),
            "Order #401 confirmed",
            "Thanks for your order! Your order total ($48.00) is being prepared to ship.",
            dec,
        );
        paren_total.triage = Some(inbox_api::ThreadTriageRow {
            state: inbox_api::TriageState::Ready,
            bucket: inbox_api::SidebarBucket::ReceiptsRecords,
            short_summary: Some("Maple Roasters confirmed order #401 ($48.00).".into()),
            decided_by: inbox_api::DecidedBy::Decisions,
            ..inbox_api::ThreadTriageRow::default()
        });
        assert_eq!(decide(&paren_total, None, &open_ctx), None, "bracketed order total must never become -$48.00");

        // Bare "Total:" at start of sentence still works cleanly:
        let clean_total = make_summary(
            "n3-ok1",
            "Maple Roasters",
            Some("orders@mapleroasters.example"),
            "Order #402 confirmed",
            "Thanks for your order! Total: $48.00.",
            dec,
        );
        assert_eq!(decide(&clean_total, None, &open_ctx).as_deref(), Some("$48.00"));

        // --- Finding #6: Exact SummaryFact label allow-list & $0.00 rejection ---
        let base_s = make_summary("f1", "Shop", Some("orders@shop.example"), "Order #99", "Receipt attached.", dec);
        for (bad_label, bad_val) in [
            ("Subtotal", "$48.00"),
            ("Tip amount", "$7.50"),
            ("Total savings", "$25.00"),
            ("Minimum due", "$35.00"),
            ("Service charge", "$4.00"),
            ("Total", "$0.00"),
        ] {
            let detail = ThreadTriage {
                summary: Some(inbox_api::ThreadSummary {
                    lead: "Order".into(),
                    bullets: vec![],
                    hero: None,
                    facts: vec![inbox_api::SummaryFact { label: bad_label.into(), value: bad_val.into(), copyable: false }],
                    open_questions: vec![],
                    settled: vec![],
                    eligibility: inbox_api::SummaryEligibility::Optional,
                    provenance_msg_id: None,
                }),
                ..ThreadTriage::default()
            };
            assert_eq!(decide(&base_s, Some(&detail), &open_ctx), None, "fact ({bad_label}: {bad_val}) must be None");
        }

        assert_eq!(export_incomplete_sum_note(0, 0), None);
        assert_eq!(
            export_incomplete_sum_note(5, 0).as_deref(),
            Some("Totals are read from email previews and may not be complete.")
        );
        assert_eq!(
            export_incomplete_sum_note(5, 1).as_deref(),
            Some("Not a complete total — 1 of 5 receipts has no sure amount.")
        );
        assert_eq!(
            export_incomplete_sum_note(5, 3).as_deref(),
            Some("Not a complete total — 3 of 5 receipts have no sure amount.")
        );
    }

    #[test]
    fn truncated_preview_amount_at_boundary_returns_none() {
        let clock = fixed_clock(2026, 12, 17);
        let dec = utc_ms(2026, 12, 14);
        let ctx = AmountContext::default();
        let decide = |s: &Summary| {
            ReceiptRecord::from_summary_with_context(0, s, None, &clock, &ctx)
                .amount
                .map(|a| a.format_display())
        };

        // 300-char preview cut mid-number: "Total paid: £64.95" -> "Total paid: £64"
        let r036_preview = "Hi Callum, Thanks for your order #BO-41190 with Bracken Outdoor. We have taken payment of £64.95 from your Visa ending 3812. Items: - Insulated Stainless Flask 750ml (Slate) x1 — £32.00 - Titanium Camping Mug 450ml x1 — £28.00 Subtotal (incl. VAT): £60.00 DPD Next-Day Delivery: £4.95 Total paid: £64";
        let mut r036 = make_summary(
            "trunc-1",
            "Bracken Outdoor UK",
            Some("orders@brackenoutdoor.example"),
            "Your Bracken Outdoor dispatch confirmation #BO-41190",
            r036_preview,
            dec,
        );
        r036.triage = Some(inbox_api::ThreadTriageRow {
            state: inbox_api::TriageState::Ready,
            bucket: inbox_api::SidebarBucket::ReceiptsRecords,
            short_summary: Some("Bracken Outdoor UK dispatch confirmation.".into()),
            decided_by: inbox_api::DecidedBy::Decisions,
            ..inbox_api::ThreadTriageRow::default()
        });
        assert_eq!(decide(&r036), None, "amount cut at 300-char preview end must be None");

        // Decimal-dot cut at 300-char boundary: "Total paid: £64."
        let mut r036_dot = r036.clone();
        r036_dot.facts.preview = format!("{}.", &r036_preview[..r036_preview.len()]);
        assert_eq!(decide(&r036_dot), None, "amount ending in dot at cut boundary must be None");

        // Ellipsis-cut preview even when short: "Order confirmed. Total paid: £64…"
        let ell = make_summary(
            "trunc-2",
            "Bracken Outdoor UK",
            Some("orders@brackenoutdoor.example"),
            "Order confirmed",
            "Order confirmed. Total paid: £64…",
            dec,
        );
        assert_eq!(decide(&ell), None, "amount touching ellipsis end must be None");

        // Uncut short preview still counts cleanly.
        let short_ok = make_summary(
            "trunc-ok-1",
            "Harbor Coffee",
            Some("receipts@harborcoffee.example"),
            "Your receipt",
            "Total paid: $14.50",
            dec,
        );
        assert_eq!(decide(&short_ok).as_deref(), Some("$14.50"));

        // 300-char preview where the total appears well before the cut still counts.
        let pad = "x".repeat(260);
        let mid_ok = make_summary(
            "trunc-ok-2",
            "Harbor Coffee",
            Some("receipts@harborcoffee.example"),
            "Your receipt",
            &format!("Total paid: $14.50. Thank you! {pad}"),
            dec,
        );
        assert_eq!(decide(&mid_ok).as_deref(), Some("$14.50"));
    }
}
