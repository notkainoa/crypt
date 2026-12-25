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
fn scan_amount_spans(text: &str) -> Vec<(usize, usize)> {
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
        } else if text[cursor..].starts_with('-') {
            // Only treat '-' as minus if preceded by start or non-alphanumeric (avoid "Order-100").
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
                end = next_pos;
            } else {
                break;
            }
        } else if ch == ' ' || ch == '\u{00A0}' {
            // Space thousands separator only if followed by exactly 3 digits (e.g. "1 250,00 €").
            let next_pos = end + ch.len_utf8();
            let after = &text[next_pos..];
            let digit_run = after.bytes().take_while(u8::is_ascii_digit).count();
            if digit_run == 3 {
                end = next_pos;
            } else {
                break;
            }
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

impl ReceiptRecord {
    /// Extracts merchant, amount, order/confirmation number, due date, category, and local calendar
    /// month from a Wave A `Summary` (optionally enriched with full `ThreadTriage` facts).
    pub fn from_summary(
        summary_index: usize,
        summary: &Summary,
        triage_detail: Option<&ThreadTriage>,
        clock: &LocalClock,
    ) -> Self {
        let detected_glance = glance::read(&GlanceSource {
            subject: &summary.facts.subject,
            from: summary.facts.sender_address.as_deref(),
            text: &summary.facts.preview,
            html: None,
            authenticated: None,
            date_ms: summary.facts.date,
        });

        let (merchant, merchant_key) = extract_merchant(summary, triage_detail);
        let category = classify_record(summary, triage_detail, detected_glance.as_ref());
        let amount = extract_record_amount(summary, triage_detail, detected_glance.as_ref());
        let is_refund = amount.as_ref().is_some_and(|a| a.is_refund)
            || matches!(
                detected_glance,
                Some(Glance::Total(ref t)) if t.kind == TotalKind::Refund
            )
            || contains_word(&summary.facts.subject.to_ascii_lowercase(), "refund");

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

fn extract_record_amount(
    summary: &Summary,
    triage_detail: Option<&ThreadTriage>,
    detected_glance: Option<&Glance>,
) -> Option<MoneyAmount> {
    let refund_subject = contains_word(&summary.facts.subject.to_ascii_lowercase(), "refund")
        || contains_word(&summary.facts.subject.to_ascii_lowercase(), "credit memo");

    // 1. Structured Wave A `SummaryFact` labeled Amount / Total / Refund / Balance.
    if let Some(facts) = triage_detail.and_then(|t| t.summary.as_ref()).map(|s| &s.facts)
        && let Some(fact) = find_fact(
            facts,
            &["amount", "total", "paid", "due", "balance", "refund", "charge", "price"],
        )
        && let Some(mut amt) =
            parse_amount(&fact.value).or_else(|| extract_amount_from_text(&fact.value))
    {
        if refund_subject || fact.label.to_ascii_lowercase().contains("refund") {
            mark_refund(&mut amt);
        }
        return Some(amt);
    }

    // 2. Deterministic `crate::mail::glance` total extraction.
    if let Some(Glance::Total(total)) = detected_glance
        && let Some(mut amt) = parse_amount(&total.amount)
    {
        if total.kind == TotalKind::Refund || refund_subject {
            mark_refund(&mut amt);
        }
        return Some(amt);
    }

    // 3. Wave A `PayInvoice` suggested action labels (e.g. `"Pay $42.10"`).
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
            && let Some(amt) = extract_amount_from_action(action)
        {
            return Some(amt);
        }
    }

    // 4. Context-aware scan over short_summary, subject, and preview.
    if let Some(short) = summary.triage.as_ref().and_then(|t| t.short_summary.as_deref())
        && let Some(mut amt) = extract_amount_from_text(short)
    {
        if refund_subject {
            mark_refund(&mut amt);
        }
        return Some(amt);
    }

    if let Some(mut amt) = extract_amount_from_text(&summary.facts.subject) {
        if refund_subject {
            mark_refund(&mut amt);
        }
        return Some(amt);
    }

    let mut amt = extract_amount_from_text(&summary.facts.preview)?;
    if refund_subject {
        mark_refund(&mut amt);
    }
    Some(amt)
}

fn extract_amount_from_action(action: &SuggestedAction) -> Option<MoneyAmount> {
    extract_amount_from_text(&action.label)
        .or_else(|| action.detail.as_deref().and_then(extract_amount_from_text))
}

fn mark_refund(amt: &mut MoneyAmount) {
    amt.is_refund = true;
    if amt.minor_units > 0 {
        amt.minor_units = -amt.minor_units;
    }
}

/// Aggregated rollup for one calendar month inside `ReceiptsView`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MonthGroup {
    pub month: YearMonth,
    pub label: String,
    pub short_label: String,
    pub record_count: usize,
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
        Self::build_with_details(summaries, &empty, state, clock)
    }

    /// Builds the Receipts & Records view-model enriched with any cached full `ThreadTriage`
    /// records (giving access to verbatim `ThreadSummary.facts`).
    pub fn build_with_details(
        summaries: &[Summary],
        details: &HashMap<Key, ThreadTriage>,
        state: &ReceiptsState,
        clock: &LocalClock,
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
            extracted.push(ReceiptRecord::from_summary(idx, summary, detail, clock));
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
                MonthGroup {
                    month,
                    label: month.label(),
                    short_label: month.short_label(),
                    record_count: record_indices.len(),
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

/// Extracts deduplicated thread `Summary` rows currently held by `mail.list()`.
pub fn summaries_from_mail(mail: &crate::mail::Mail) -> Vec<Summary> {
    mail.list()
        .held()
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
#[derive(Debug, Default)]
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
pub(super) type DrawnStamp = (u64, u64, u64, i64, ReceiptFilter, PeriodFilter);

impl crate::mail::Mail {
    /// `Drawn`, while Receipts & Records is the list on screen.
    pub fn receipts_drawn(&self) -> Option<std::rc::Rc<Drawn>> {
        if self.finder().is_some() || !is_records_scope(self.band_scope()) {
            return None;
        }
        let stamp: DrawnStamp = (self.list().version, self.epoch(), self.receipts.rev, self.clock().today(), self.receipts.filter, self.receipts.period);
        if let Some((at, drawn)) = self.receipts_seen.borrow().as_ref()
            && *at == stamp
        {
            return Some(drawn.clone());
        }
        let summaries = summaries_from_mail(self);
        let view = ReceiptsView::build(&summaries, &self.receipts, self.clock());
        let rows = view.months.iter().filter(|m| !m.collapsed).flat_map(|m| &m.record_indices);
        let keys: Vec<Key> = rows.filter_map(|&r| summaries.get(view.records[r].summary_index)).map(|s| s.key.clone()).collect();
        // Also where every row loaded so far fits: those of the pages to come may not.
        let chosen = &self.receipts;
        let narrowed = keys.len() < summaries.len() || chosen.filter != ReceiptFilter::All || chosen.period != PeriodFilter::AllTime || !chosen.search_query.trim().is_empty() || !chosen.collapsed_months.is_empty();
        let drawn = std::rc::Rc::new(Drawn { set: keys.iter().cloned().collect(), narrowed, keys });
        *self.receipts_seen.borrow_mut() = Some((stamp, drawn.clone()));
        Some(drawn)
    }

    /// A tab, a period or a month folded: what isn't shown any more isn't picked any more either.
    pub fn receipts_show(&mut self, change: impl FnOnce(&mut ReceiptsState)) {
        let at = (self.receipts.filter, self.receipts.period);
        change(&mut self.receipts);
        // Another tab or period is another list, whose rows say anew that they are on screen.
        if at != (self.receipts.filter, self.receipts.period) {
            self.receipts_lit.clear();
        }
        self.picks_as_drawn();
    }

    /// A receipt's row came on screen (`on`) or left it.
    pub fn receipt_seen(&mut self, key: &Key, on: bool) {
        // (A row that went with its month or its mail never said that it left.)
        if let Some(drawn) = self.receipts_drawn() {
            self.receipts_lit.retain(|k| drawn.has(k));
        }
        if on {
            self.receipts_lit.insert(key.clone());
        } else {
            self.receipts_lit.remove(key);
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
/// list-rhythm padding, so it can sit inside either a flow wrapper or a sticky section band.
pub fn month_group_header_strip_with_export<S: 'static>(
    k: &Kit,
    group: &MonthGroup,
    on_toggle: impl Fn(&mut S, YearMonth, &mut Tx) + 'static,
    on_export: Option<impl Fn(&mut S, &mut Tx) + 'static>,
) -> El {
    let i = theme::ink(k.dark);
    let month = group.month;
    let chevron = if group.collapsed {
        &glyphs::CARET_RIGHT
    } else {
        &glyphs::CHEVRON_DOWN
    };
    let totals = group.totals_display();
    let label = if group.totals.is_empty() {
        format!("{}, {}", group.label, plural_records(group.record_count))
    } else {
        format!(
            "{}, {}, total {totals}",
            group.label,
            plural_records(group.record_count)
        )
    };
    let lead_x = crate::parts::rows::heading_x(false);
    let trail_x = f::end().max(16.0);
    let has_export = on_export.is_some();

    let mut header = row()
        .key(format!("receipts-month-head-{}", month.iso()))
        .role("button")
        .label(label)
        .expanded(!group.collapsed);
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
        .radius(depth::row())
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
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

    if !group.totals.is_empty() {
        let font = TextStyle::new(12.0, 520.0).lh(16.0).features("'tnum' 1");
        let wide = |words: &str, font: TextStyle| rune::text::measure(words, &[], font, None).0.ceil();
        // What the name, the count and Export leave of the list, as last laid out.
        let room = rune::memo::layout_size("list-frame").map_or(f32::MAX, |[w, _]| {
            let name = wide(&group.label, TextStyle::new(12.5, 600.0)) + wide(&group.record_count.to_string(), CHIP_COUNT_FONT);
            let export = if has_export { 6.0 + 4.0 + 5.0 + 4.0 + 7.0 + 11.0 + 4.0 + wide("Export", CHIP_COUNT_FONT) + 7.0 } else { 0.0 };
            w - lead_x - 10.0 - name - 8.0 - 4.0 * 6.0 - export - trail_x
        });
        header = header.child(
            text(currency_rollup_in(&group.totals, room, |words| wide(words, font)))
                .font(font)
                .color(i.faint)
                .group_color(i.muted)
                .a11y_hidden(),
        );
    }

    header = header.on_press_tx(move |s: &mut S, tx: &mut Tx| on_toggle(s, month, tx));

    if let Some(export_cb) = on_export {
        let export_btn = k.interactive(theme::craft::press(
            row()
                .key("receipts-inline-export-btn")
                .role("button")
                .label("Export receipts and spend summary")
                .help(tooltip::unless_touch("Export receipts & spend summary".to_owned()))
                .h(22.0)
                .px(7.0)
                .gap(4.0)
                .center_y()
                .radius(5.0)
                .fill(i.chip)
                .focusable(true)
                .focus_ring(2.0, 1.0, i.accent)
                .hover_group()
                .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                .cursor(Cursor::Pointer)
                .child(icon(&EXPORT_CSV_ICON, 11.0).color(i.muted).group_color(i.text).a11y_hidden())
                .child(text("Export").font(CHIP_COUNT_FONT).color(i.muted).group_color(i.text).a11y_hidden())
                .on_press_tx(move |s: &mut S, tx: &mut Tx| export_cb(s, tx)),
        ));
        row()
            .key(format!("receipts-month-strip-{}", month.iso()))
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
    on_action: impl Fn(&mut S, ReceiptsUiAction, &mut Tx) + Clone + 'static,
    on_close: impl Fn(&mut S, &mut Tx) + Clone + 'static,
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
        .child(
            col()
                .gap(3.0)
                .child(
                    text(format!("{period_label} · {}", plural_records(visible_count)))
                        .font(ty::META)
                        .color(i.muted),
                )
                .child(
                    text(active_totals)
                        .font(TextStyle::new(16.0, 620.0).lh(22.0).features("'tnum' 1"))
                        .color(i.text),
                ),
        );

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
                text(m.totals_display())
                    .font(weight(ty::META, 520.0))
                    .color(i.text),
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

    let can_export = visible_count > 0;
    let export_cb = on_action;
    let cta_label = if can_export {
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

    let foot = row()
        .key("receipts-export-foot")
        .w_full()
        .px(20.0)
        .py(12.0)
        .center_y()
        .justify_between()
        .gap(10.0)
        .child(text(if cfg!(target_os = "macos") { "Opens in Numbers or Excel" } else { "Opens in Excel" }).font(ty::META).color(i.muted).truncate().min_w(0.0).shrink())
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
    let summaries = summaries_from_mail(&s.mail);
    let view = ReceiptsView::build(&summaries, &s.mail.receipts, s.mail.clock());
    let panel = export_modal_panel::<crate::app::App>(
        k,
        &s.mail.receipts,
        &view,
        |s: &mut crate::app::App, action: ReceiptsUiAction, tx: &mut Tx| {
            let now_ms = inbox_core::time::now_ms();
            match action {
                ReceiptsUiAction::ExportCsv => {
                    let rows = summaries_from_mail(&s.mail);
                    let rv = ReceiptsView::build(&rows, &s.mail.receipts, s.mail.clock());
                    let export = rv.export_csv(&s.mail.receipts);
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
                    s.mail.receipts.apply(&other, now_ms);
                    s.mail.reconcile_receipts_filter();
                    tx.wake_at(tx.clock());
                }
            }
        },
        |s: &mut crate::app::App, tx: &mut Tx| {
            s.send(crate::mail::Event::CloseOverlay, tx);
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
            let _export_modal = export_modal_panel::<DummyState>(&k, &state, &view, |_, _, _| {}, |_, _| {});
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
            export_modal_panel::<ModalHost>(&k, &s.state, &s.view, |_, _, _| {}, |_, _| {})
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
}
