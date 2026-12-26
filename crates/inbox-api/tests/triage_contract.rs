#![allow(clippy::expect_used, clippy::unwrap_used)]

//! Wave B6: Exhaustive serde round-trip, backward/forward compatibility,
//! normalization, and lane classification contract tests for Aplos AI triage
//! and chat wire types (`inbox-api`).

use inbox_api::mail::Card;
use inbox_api::triage::*;
use inbox_api::wire::{ClientMessage, PROTOCOL, ServerMessage, misaddressed};
use inbox_api::{Answer, Command, Event, Fault, Key, Notice, ReaderPage, SearchPage, Summary};
use inbox_core::model::Category;
use inbox_core::settings::{SHORT_HUMAN_CHARS, Settings, ThreadReadMode};
use inbox_core::views::{HOME_NEEDS_YOU, HOME_NEW_PEOPLE, HOME_UPDATES, HOME_WAITING_ON, PresetId};
use zeroize::Zeroizing;

fn round_trip<T>(value: &T) -> T
where
    T: serde::Serialize + for<'de> serde::Deserialize<'de>,
{
    let json = serde_json::to_string(value).expect("serialize");
    serde_json::from_str(&json).expect("deserialize")
}

#[test]
fn aplos_job_slugs_serde_aliases_and_defaults() {
    let cases = [
        (AplosJob::Ask, "ask", SidebarBucket::Home, Some(HomeSection::NeedsYou), Treatment::Brief),
        (AplosJob::Update, "update", SidebarBucket::Home, Some(HomeSection::Updates), Treatment::Line),
        (AplosJob::Read, "read", SidebarBucket::Newsletters, None, Treatment::Full),
        (AplosJob::NewPerson, "new_person", SidebarBucket::Home, Some(HomeSection::NewPeople), Treatment::Full),
        (AplosJob::Record, "record", SidebarBucket::ReceiptsRecords, None, Treatment::Hidden),
        (AplosJob::Other, "other", SidebarBucket::EverythingElse, None, Treatment::Hidden),
    ];
    assert_eq!(AplosJob::ALL.len(), cases.len());
    assert_eq!(AplosJob::default(), AplosJob::Other);

    for (job, slug, bucket, section, treatment) in cases {
        assert_eq!(job.slug(), slug);
        assert_eq!(AplosJob::from_slug(slug), Some(job));
        assert_eq!(serde_json::to_string(&job).unwrap(), format!("\"{slug}\""));
        assert_eq!(round_trip(&job), job);
        assert_eq!(job.default_bucket(), bucket);
        assert_eq!(job.default_section(), section);
        assert_eq!(job.default_treatment(), treatment);
    }

    // Legacy / camelCase alias on wire and from_slug.
    assert_eq!(serde_json::from_str::<AplosJob>("\"newPerson\"").unwrap(), AplosJob::NewPerson);
    assert_eq!(AplosJob::from_slug("newPerson"), Some(AplosJob::NewPerson));
    assert_eq!(AplosJob::from_slug("nonexistent"), None);
}

#[test]
fn sidebar_bucket_slugs_scopes_labels_and_aliases() {
    let cases = [
        (SidebarBucket::Home, "home", "@inboxes", "Inbox"),
        (SidebarBucket::ReceiptsRecords, "receipts_records", BUCKET_RECORDS, "Receipts & Records"),
        (SidebarBucket::Newsletters, "newsletters", BUCKET_NEWSLETTERS, "Newsletters"),
        (SidebarBucket::EverythingElse, "everything_else", BUCKET_EVERYTHING_ELSE, "Other"),
    ];
    assert_eq!(SidebarBucket::ALL.len(), cases.len());
    assert_eq!(
        SidebarBucket::BUCKETS,
        [SidebarBucket::ReceiptsRecords, SidebarBucket::Newsletters, SidebarBucket::EverythingElse]
    );
    assert_eq!(SidebarBucket::default(), SidebarBucket::Home);

    for (bucket, slug, scope, label) in cases {
        assert_eq!(bucket.slug(), slug);
        assert_eq!(SidebarBucket::from_slug(slug), Some(bucket));
        assert_eq!(bucket.scope_str(), scope);
        assert_eq!(SidebarBucket::from_scope(scope), Some(bucket));
        assert_eq!(bucket.label(), label);
        assert_eq!(serde_json::to_string(&bucket).unwrap(), format!("\"{slug}\""));
        assert_eq!(round_trip(&bucket), bucket);
    }

    // Backward-compatible aliases (wire + from_slug).
    let aliases = [
        ("inbox", SidebarBucket::Home),
        ("receiptsRecords", SidebarBucket::ReceiptsRecords),
        ("records", SidebarBucket::ReceiptsRecords),
        ("receipts", SidebarBucket::ReceiptsRecords),
        ("everythingElse", SidebarBucket::EverythingElse),
        ("other", SidebarBucket::EverythingElse),
    ];
    for (alias, expected) in aliases {
        assert_eq!(SidebarBucket::from_slug(alias), Some(expected), "from_slug({alias})");
        assert_eq!(
            serde_json::from_str::<SidebarBucket>(&format!("\"{alias}\"")).unwrap(),
            expected,
            "serde alias {alias}"
        );
    }
    assert_eq!(SidebarBucket::from_slug("archive"), None);
    assert_eq!(SidebarBucket::from_scope("@home"), None);
    assert_eq!(SidebarBucket::from_scope("@live"), None);
}

#[test]
fn home_section_slugs_legacy_tab_aliases_and_for_job() {
    assert_eq!(HOME_SECTIONS, [HOME_NEEDS_YOU, HOME_UPDATES, HOME_NEW_PEOPLE, HOME_WAITING_ON]);
    assert_eq!(HomeSection::ALL, [HomeSection::NeedsYou, HomeSection::Updates, HomeSection::NewPeople, HomeSection::WaitingOn]);
    assert_eq!(HomeSection::default(), HomeSection::NeedsYou);

    let canonical = [
        (HomeSection::NeedsYou, "needs_you", "Needs you"),
        (HomeSection::Updates, "updates", "Updates"),
        (HomeSection::NewPeople, "new_people", "New people"),
        (HomeSection::WaitingOn, "waiting_on", "Waiting on"),
    ];
    for (sec, slug, label) in canonical {
        assert_eq!(sec.slug(), slug);
        assert_eq!(sec.label(), label);
        assert_eq!(HomeSection::from_slug(slug), Some(sec));
        assert_eq!(split_section_id(slug), Some(slug));
        assert!(is_home_kind(slug));
        assert_eq!(serde_json::to_string(&sec).unwrap(), format!("\"{slug}\""));
        assert_eq!(round_trip(&sec), sec);
    }

    // Legacy tab aliases: important/do_now -> needs_you, follow_up -> waiting_on, feed/other -> updates.
    let legacy_tab_cases = [
        ("important", "needs_you", HomeSection::NeedsYou),
        ("do_now", "needs_you", HomeSection::NeedsYou),
        ("doNow", "needs_you", HomeSection::NeedsYou),
        ("needsYou", "needs_you", HomeSection::NeedsYou),
        ("follow_up", "waiting_on", HomeSection::WaitingOn),
        ("followUp", "waiting_on", HomeSection::WaitingOn),
        ("waitingOn", "waiting_on", HomeSection::WaitingOn),
        ("feed", "updates", HomeSection::Updates),
        ("other", "updates", HomeSection::Updates),
        ("newPeople", "new_people", HomeSection::NewPeople),
    ];
    for (alias, expected_slug, expected_section) in legacy_tab_cases {
        assert_eq!(split_section_id(alias), Some(expected_slug), "split_section_id({alias})");
        assert_eq!(HomeSection::from_slug(alias), Some(expected_section), "from_slug({alias})");
    }

    // Wire serde aliases declared on HomeSection.
    for (alias, expected) in [
        ("needsYou", HomeSection::NeedsYou),
        ("do_now", HomeSection::NeedsYou),
        ("doNow", HomeSection::NeedsYou),
        ("important", HomeSection::NeedsYou),
        ("newPeople", HomeSection::NewPeople),
        ("waitingOn", HomeSection::WaitingOn),
        ("follow_up", HomeSection::WaitingOn),
        ("followUp", HomeSection::WaitingOn),
    ] {
        assert_eq!(
            serde_json::from_str::<HomeSection>(&format!("\"{alias}\"")).unwrap(),
            expected,
            "HomeSection serde alias {alias}"
        );
    }

    // Unknown / custom saved split ids are not Home sections.
    assert_eq!(split_section_id("saved-split-123"), None);
    assert_eq!(HomeSection::from_slug("saved-split-123"), None);
    assert!(!is_home_kind("People"));
    assert!(!is_home_kind("important"));

    // HomeSection::for_job with awaiting_reply false vs true.
    assert_eq!(HomeSection::for_job(AplosJob::Ask, false), Some(HomeSection::NeedsYou));
    assert_eq!(HomeSection::for_job(AplosJob::Ask, true), Some(HomeSection::WaitingOn));
    assert_eq!(HomeSection::for_job(AplosJob::Update, false), Some(HomeSection::Updates));
    assert_eq!(HomeSection::for_job(AplosJob::Update, true), Some(HomeSection::WaitingOn));
    assert_eq!(HomeSection::for_job(AplosJob::NewPerson, false), Some(HomeSection::NewPeople));
    assert_eq!(HomeSection::for_job(AplosJob::NewPerson, true), Some(HomeSection::WaitingOn));
    // Non-Home jobs never land on Home even if awaiting_reply is true.
    assert_eq!(HomeSection::for_job(AplosJob::Read, false), None);
    assert_eq!(HomeSection::for_job(AplosJob::Read, true), None);
    assert_eq!(HomeSection::for_job(AplosJob::Record, false), None);
    assert_eq!(HomeSection::for_job(AplosJob::Record, true), None);
    assert_eq!(HomeSection::for_job(AplosJob::Other, false), None);
    assert_eq!(HomeSection::for_job(AplosJob::Other, true), None);
}

#[test]
fn scope_helpers_and_splits_preset_match_wave_a_contract() {
    assert_eq!(HOME_SCOPE, "@home");
    assert_eq!(BUCKET_SCOPES, [BUCKET_RECORDS, BUCKET_NEWSLETTERS, BUCKET_EVERYTHING_ELSE]);

    for b in BUCKET_SCOPES {
        assert!(is_bucket_scope(b));
    }
    assert!(!is_bucket_scope(HOME_SCOPE));
    assert!(!is_bucket_scope("@inboxes"));
    assert!(!is_bucket_scope("@live"));

    // @home, newsletters, and everything_else are 30-day windowed; records is NOT windowed.
    assert!(windowed_scope(HOME_SCOPE));
    assert!(windowed_scope(BUCKET_NEWSLETTERS));
    assert!(windowed_scope(BUCKET_EVERYTHING_ELSE));
    assert!(!windowed_scope(BUCKET_RECORDS));
    assert!(!windowed_scope("@live"));

    // Splits preset defines the 4 canonical Home sections in order.
    let spec = PresetId::Splits.spec();
    let ids: Vec<&str> = spec.sections.iter().map(|s| s.id).collect();
    assert_eq!(ids, HOME_SECTIONS);
    let names: Vec<&str> = spec.sections.iter().map(|s| s.name).collect();
    assert_eq!(names, ["Needs you", "Updates", "New people", "Waiting on"]);

    // Query::matches_kind matches Home section slugs by `kinds` alone, and bundle kinds by fallback categories.
    let needs_you = &spec.sections[0].query;
    assert!(needs_you.matches_kind(HOME_NEEDS_YOU, Category::Promotions, false, false, false));
    assert!(!needs_you.matches_kind(HOME_UPDATES, Category::People, false, false, false));
    assert!(needs_you.matches_kind("People", Category::People, false, false, false));
    assert!(!needs_you.matches_kind("Newsletters", Category::Newsletters, false, false, false));

    let updates = &spec.sections[1].query;
    assert!(updates.matches_kind(HOME_UPDATES, Category::Promotions, false, false, false));
    assert!(updates.matches_kind("Deliveries", Category::Deliveries, false, false, false));
    assert!(updates.matches_kind("Notifications", Category::Notifications, false, false, false));
    assert!(!updates.matches_kind("Receipts", Category::Receipts, false, false, false));
}

#[test]
fn treatment_triage_state_decided_by_and_summary_eligibility_round_trip() {
    assert_eq!(Treatment::default(), Treatment::Full);
    for (t, slug) in [
        (Treatment::Line, "line"),
        (Treatment::Brief, "brief"),
        (Treatment::Full, "full"),
        (Treatment::Hidden, "hidden"),
    ] {
        assert_eq!(t.slug(), slug);
        assert_eq!(Treatment::from_slug(slug), Some(t));
        assert_eq!(serde_json::to_string(&t).unwrap(), format!("\"{slug}\""));
        assert_eq!(round_trip(&t), t);
    }
    assert_eq!(Treatment::from_slug("collapsed"), None);

    assert_eq!(TriageState::default(), TriageState::Pending);
    for (s, slug, places) in [
        (TriageState::Pending, "pending", false),
        (TriageState::Seeded, "seeded", true),
        (TriageState::Ready, "ready", true),
        (TriageState::Stale, "stale", true),
        (TriageState::Failed, "failed", false),
    ] {
        assert_eq!(s.slug(), slug);
        assert_eq!(TriageState::from_slug(slug), Some(s));
        assert_eq!(s.places(), places);
        assert_eq!(serde_json::to_string(&s).unwrap(), format!("\"{slug}\""));
        assert_eq!(round_trip(&s), s);
    }
    assert_eq!(TriageState::from_slug("done"), Some(TriageState::Ready));
    assert_eq!(TriageState::from_slug("error"), Some(TriageState::Failed));
    assert_eq!(TriageState::from_slug("mystery"), None);

    assert_eq!(DecidedBy::default(), DecidedBy::Unknown);
    for (d, slug) in [
        (DecidedBy::Unknown, "unknown"),
        (DecidedBy::Facts, "facts"),
        (DecidedBy::Heuristic, "heuristic"),
        (DecidedBy::Decisions, "decisions"),
        (DecidedBy::Thinking, "thinking"),
        (DecidedBy::KindMemory, "kind_memory"),
        (DecidedBy::User, "user"),
    ] {
        assert_eq!(d.slug(), slug);
        assert_eq!(DecidedBy::from_slug(slug), d);
        assert_eq!(serde_json::to_string(&d).unwrap(), format!("\"{slug}\""));
        assert_eq!(round_trip(&d), d);
    }
    assert_eq!(DecidedBy::from_slug("you"), DecidedBy::User);
    assert_eq!(serde_json::from_str::<DecidedBy>("\"you\"").unwrap(), DecidedBy::User);
    assert_eq!(DecidedBy::from_slug("future_engine"), DecidedBy::Unknown);

    assert_eq!(SummaryEligibility::default(), SummaryEligibility::Skip);
    for (e, slug) in [
        (SummaryEligibility::Skip, "skip"),
        (SummaryEligibility::Optional, "optional"),
        (SummaryEligibility::Recommended, "recommended"),
    ] {
        assert_eq!(serde_json::to_string(&e).unwrap(), format!("\"{slug}\""));
        assert_eq!(round_trip(&e), e);
    }
}

#[test]
fn settings_thread_read_mode_and_ai_flags_backward_compat() {
    assert_eq!(SHORT_HUMAN_CHARS, 300);
    assert_eq!(ThreadReadMode::default(), ThreadReadMode::Smart);
    for (mode, slug) in [
        (ThreadReadMode::Smart, "smart"),
        (ThreadReadMode::Summary, "summary"),
        (ThreadReadMode::Full, "full"),
    ] {
        assert_eq!(serde_json::to_string(&mode).unwrap(), format!("\"{slug}\""));
        assert_eq!(round_trip(&mode), mode);
    }

    // Legacy settings JSON without Aplos fields defaults cleanly.
    let legacy: Settings = serde_json::from_str("{}").expect("empty legacy settings");
    assert_eq!(legacy.thread_read_mode, ThreadReadMode::Smart);
    assert!(legacy.ai_row_summaries);
    assert!(legacy.ai_row_actions);
    assert!(legacy.ai_home_sorting);

    // opens_in_summary behavior across modes.
    assert!(!ThreadReadMode::Full.opens_in_summary(true, Some(1000), false));
    assert!(!ThreadReadMode::Smart.opens_in_summary(false, Some(1000), false));
    assert!(!ThreadReadMode::Smart.opens_in_summary(true, Some(1000), true));
    assert!(!ThreadReadMode::Smart.opens_in_summary(true, Some(250), false));
    assert!(ThreadReadMode::Smart.opens_in_summary(true, Some(301), false));
    assert!(ThreadReadMode::Summary.opens_in_summary(true, Some(50), true));
    assert!(!ThreadReadMode::Summary.opens_in_summary(false, Some(50), false));
}

#[test]
fn action_kind_round_trip_mutates_and_unknown_forward_compat() {
    let all_known = [
        (ActionKind::QuickReply, "quick_reply", false),
        (ActionKind::AiDraftReply, "ai_draft_reply", false),
        (ActionKind::ReplyAll, "reply_all", true),
        (ActionKind::Archive, "archive", true),
        (ActionKind::Snooze, "snooze", true),
        (ActionKind::FollowUp, "follow_up", true),
        (ActionKind::OpenLink, "open_link", false),
        (ActionKind::TrackPackage, "track_package", false),
        (ActionKind::PayInvoice, "pay_invoice", true),
        (ActionKind::RsvpAccept, "rsvp_accept", true),
        (ActionKind::RsvpDecline, "rsvp_decline", true),
        (ActionKind::RsvpMaybe, "rsvp_maybe", true),
        (ActionKind::AddToCalendar, "add_to_calendar", true),
        (ActionKind::Unsubscribe, "unsubscribe", true),
        (ActionKind::CopyCode, "copy_code", false),
        (ActionKind::ViewAttachment, "view_attachment", false),
        (ActionKind::ReviewDoc, "review_doc", false),
        (ActionKind::AllowSender, "allow_sender", true),
        (ActionKind::BlockSender, "block_sender", true),
        (ActionKind::MoveBucket, "move_bucket", true),
    ];

    for (kind, wire, mutates) in all_known {
        assert_eq!(serde_json::to_string(&kind).unwrap(), format!("\"{wire}\""));
        assert_eq!(round_trip(&kind), kind);
        assert_eq!(kind.mutates(), mutates, "mutates({wire})");
    }

    // Unknown action kinds from a newer engine deserialize safely to ActionKind::Unknown and do not mutate.
    for future in ["\"pay_with_apple\"", "\"schedule_zoom\"", "\"future_v2_action\""] {
        let parsed: ActionKind = serde_json::from_str(future).expect("unknown action kind parses");
        assert_eq!(parsed, ActionKind::Unknown);
        assert!(!parsed.mutates());
    }

    // A SuggestedAction carrying an unknown future kind deserializes cleanly and is filtered out by live().
    let future_action_json = r#"{
        "id": "act-0123456789abcdef",
        "kind": "delegate_to_robot",
        "slot": "row_primary",
        "label": "Delegate"
    }"#;
    let parsed: SuggestedAction = serde_json::from_str(future_action_json).expect("future SuggestedAction parses");
    assert_eq!(parsed.kind, ActionKind::Unknown);
    assert!(!parsed.live());
}

#[test]
fn suggested_action_payload_round_trip_and_stable_action_ids() {
    let mut act = SuggestedAction::new(
        action_id(ActionKind::PayInvoice, "https://pay.acme.test/inv/42"),
        ActionKind::PayInvoice,
        ActionSlot::RowPrimary,
        "Pay invoice",
    );
    assert_eq!(act.emphasis, ActionEmphasis::Primary);
    assert_eq!(act.confirm, ConfirmationPolicy::Direct);
    assert!(act.live());

    act.detail = Some("Opens pay.acme.test ($120.00)".into());
    act.url = Some("https://pay.acme.test/inv/42".into());
    act.code = Some("INV-42".into());
    act.draft_body = Some("Paid, thanks!".into());
    act.target_bucket = Some(SidebarBucket::ReceiptsRecords);
    act.target_section = Some(HomeSection::WaitingOn);
    act.confirm = ConfirmationPolicy::ConfirmPopover;

    let back = round_trip(&act);
    assert_eq!(back, act);

    // Secondary slot defaults to Secondary emphasis.
    let sec = SuggestedAction::new("act-1", ActionKind::Archive, ActionSlot::RowSecondary, "Archive");
    assert_eq!(sec.emphasis, ActionEmphasis::Secondary);
    let sec_json = serde_json::to_string(&sec).unwrap();
    assert!(!sec_json.contains("\"executed\""));
    assert!(!sec_json.contains("\"dismissed\""));
    assert!(!sec_json.contains("\"url\""));

    // Executed or dismissed actions are not live.
    let mut executed = sec.clone();
    executed.executed = true;
    assert!(!executed.live());
    let mut dismissed = sec.clone();
    dismissed.dismissed = true;
    assert!(!dismissed.live());

    // action_id format ("act-" + 16 lowercase hex chars) and collision resistance.
    let id1 = action_id(ActionKind::CopyCode, "849201");
    let id2 = action_id(ActionKind::CopyCode, "849201");
    let id3 = action_id(ActionKind::CopyCode, "849202");
    let id4 = action_id(ActionKind::OpenLink, "849201");
    assert_eq!(id1, id2);
    assert_ne!(id1, id3);
    assert_ne!(id1, id4);
    assert_eq!(id1.len(), 4 + 16);
    assert!(id1.starts_with("act-"));
    assert!(id1[4..].bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));

    // Enum round-trips for slot, emphasis, confirmation policy.
    for slot in [ActionSlot::RowPrimary, ActionSlot::RowSecondary, ActionSlot::ReaderAction, ActionSlot::QuickReply] {
        assert_eq!(round_trip(&slot), slot);
    }
    for emp in [ActionEmphasis::Primary, ActionEmphasis::Secondary, ActionEmphasis::Quiet, ActionEmphasis::Danger] {
        assert_eq!(round_trip(&emp), emp);
    }
    for pol in [ConfirmationPolicy::Direct, ConfirmationPolicy::ConfirmPopover, ConfirmationPolicy::Blocked] {
        assert_eq!(round_trip(&pol), pol);
    }
}

#[test]
fn thread_triage_row_and_full_normalization_limits_and_injection_scrub() {
    assert_eq!(MAX_ROW_ACTIONS, 2);
    assert_eq!(MAX_READER_ACTIONS, 4);
    assert_eq!(MAX_QUICK_REPLIES, 3);
    assert_eq!(SHORT_SUMMARY_MAX_CHARS, 110);
    assert_eq!(MAX_RETRIAGE_KEYS, 25);

    let make = |id: &str, kind: ActionKind, slot: ActionSlot| SuggestedAction::new(id, kind, slot, id);

    let mut executed = make("exec", ActionKind::Archive, ActionSlot::RowPrimary);
    executed.executed = true;
    let mut dismissed = make("dism", ActionKind::Snooze, ActionSlot::RowSecondary);
    dismissed.dismissed = true;
    let unknown = make("unk", ActionKind::Unknown, ActionSlot::RowPrimary);

    // Dead and Unknown actions are stripped BEFORE MAX_ROW_ACTIONS = 2 truncation.
    let raw_row = ThreadTriageRow {
        job: AplosJob::Ask,
        bucket: SidebarBucket::Home,
        section: Some(HomeSection::NeedsYou),
        treatment: Treatment::Brief,
        state: TriageState::Ready,
        decided_by: DecidedBy::Decisions,
        // Multi-byte UTF-8 summary exceeding SHORT_SUMMARY_MAX_CHARS (110).
        short_summary: Some("日本語テスト".repeat(25)),
        due_date_ms: Some(1_760_000_000_000),
        due_date_only: false,
        awaiting_reply: false,
        waiting_overdue: false,
        row_actions: vec![
            executed,
            dismissed,
            unknown,
            make("live-1", ActionKind::PayInvoice, ActionSlot::RowPrimary),
            make("live-2", ActionKind::OpenLink, ActionSlot::RowSecondary),
            make("live-3", ActionKind::Archive, ActionSlot::RowSecondary),
        ],
        quote: None,
        why: Some("Invoice due Friday".into()),
        triage_rev: 12,
    };

    let norm_row = raw_row.clone().normalized();
    assert_eq!(
        norm_row.row_actions.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
        vec!["live-1", "live-2"],
        "MAX_ROW_ACTIONS=2 keeps first two live actions after filtering dead/unknown"
    );
    let summary_str = norm_row.short_summary.as_deref().unwrap();
    assert_eq!(summary_str.chars().count(), SHORT_SUMMARY_MAX_CHARS);
    assert!(summary_str.ends_with('…'));
    assert_eq!(norm_row.section, Some(HomeSection::NeedsYou));

    // Exact boundary (110 chars) is NOT truncated.
    let exact = ThreadTriageRow {
        short_summary: Some("a".repeat(SHORT_SUMMARY_MAX_CHARS)),
        ..ThreadTriageRow::default()
    }
    .normalized();
    assert_eq!(exact.short_summary.as_deref().unwrap().len(), SHORT_SUMMARY_MAX_CHARS);
    assert!(!exact.short_summary.as_deref().unwrap().ends_with('…'));

    // Non-Home bucket clears section to None.
    for non_home in SidebarBucket::BUCKETS {
        let r = ThreadTriageRow {
            bucket: non_home,
            section: Some(HomeSection::NeedsYou),
            ..ThreadTriageRow::default()
        }
        .normalized();
        assert_eq!(r.section, None);
    }

    // Full ThreadTriage enforces MAX_READER_ACTIONS=4 and MAX_QUICK_REPLIES=3.
    let full = ThreadTriage {
        row: raw_row,
        summary: Some(ThreadSummary {
            lead: "Acme invoice #42 for $120 due Friday.".into(),
            bullets: vec![],
            hero: None,
            facts: vec![SummaryFact { label: "Total".into(), value: "$120.00".into(), copyable: true }],
            open_questions: vec!["Approve payment?".into()],
            settled: vec!["PO approved".into()],
            eligibility: SummaryEligibility::Recommended,
            provenance_msg_id: Some("e-99".into()),
        }),
        reader_actions: (0..6)
            .map(|i| make(&format!("ra-{i}"), ActionKind::OpenLink, ActionSlot::ReaderAction))
            .collect(),
        quick_replies: (0..5)
            .map(|i| make(&format!("qr-{i}"), ActionKind::QuickReply, ActionSlot::QuickReply))
            .collect(),
        confidence: 0.92,
        sure: true,
        prompt_injection_suspected: false,
        model: Some("gemini-2.5-flash".into()),
    };
    let norm_full = full.clone().normalized();
    assert_eq!(norm_full.row.row_actions.len(), MAX_ROW_ACTIONS);
    assert_eq!(norm_full.reader_actions.len(), MAX_READER_ACTIONS);
    assert_eq!(norm_full.quick_replies.len(), MAX_QUICK_REPLIES);
    assert_eq!(round_trip(&norm_full), norm_full);

    // Prompt injection suspected strips all AI-authored text/actions/summary.
    let mut injected = norm_full;
    injected.prompt_injection_suspected = true;
    let scrubbed = injected.normalized();
    assert!(scrubbed.prompt_injection_suspected);
    assert!(scrubbed.summary.is_none());
    assert!(scrubbed.reader_actions.is_empty());
    assert!(scrubbed.quick_replies.is_empty());
    assert!(scrubbed.row.row_actions.is_empty());
    assert!(scrubbed.row.short_summary.is_none());
    assert!(scrubbed.row.why.is_none());
}

#[test]
fn summary_and_reader_page_triage_fields_backward_compat() {
    // Summary with triage: None omits "triage" on wire; deserializing JSON without "triage" yields None.
    let summary = Summary {
        key: Key::new("acct1", "conv1"),
        facts: Card {
            account: "acct1".into(),
            id: "conv1".into(),
            subject: "Hello".into(),
            date: 1_700_000_000_000,
            team: false,
            unread: true,
            unread_count: 1,
            messages: 1,
            starred: false,
            attachment: false,
            draft: false,
            invite: false,
            sender: "Ann".into(),
            sender_address: Some("ann@example.com".into()),
            preview: "Hi there".into(),
            category: "People".into(),
            basis: String::new(),
            arrived_at: None,
        },
        participants: "Ann".into(),
        people: vec![],
        lead: "Ann".into(),
        mailboxes: vec!["acct1:inbox".into()],
        fresh: true,
        impostor: None,
        warning: None,
        signin: None,
        pinned: false,
        watched: false,
        reply_all: true,
        triage: None,
    };
    let no_triage_json = serde_json::to_string(&summary).unwrap();
    assert!(!no_triage_json.contains("\"triage\""));
    let back: Summary = serde_json::from_str(&no_triage_json).unwrap();
    assert!(back.triage.is_none());

    let mut with_triage = summary;
    with_triage.triage = Some(ThreadTriageRow {
        job: AplosJob::Ask,
        bucket: SidebarBucket::Home,
        section: Some(HomeSection::NeedsYou),
        treatment: Treatment::Brief,
        state: TriageState::Ready,
        decided_by: DecidedBy::Decisions,
        short_summary: Some("Ann asks to review Q3 budget".into()),
        triage_rev: 3,
        ..ThreadTriageRow::default()
    });
    let back = round_trip(&with_triage);
    assert_eq!(back.triage, with_triage.triage);

    // ReaderPage with and without triage.
    let page = ReaderPage {
        earlier: None,
        failure: None,
        failed: 0,
        ready: 1,
        start: None,
        focus: None,
        key: Key::new("acct1", "conv1"),
        title: "Hello".into(),
        revision: 4,
        total: 1,
        messages: vec![],
        next: None,
        triage: None,
    };
    let page_json = serde_json::to_string(&page).unwrap();
    assert!(!page_json.contains("\"triage\""));
    let back_page: ReaderPage = serde_json::from_str(&page_json).unwrap();
    assert!(back_page.triage.is_none());

    let mut with_full = page;
    with_full.triage = Some(ThreadTriage {
        row: with_triage.triage.unwrap(),
        summary: Some(ThreadSummary { lead: "Review Q3 budget".into(), ..ThreadSummary::default() }),
        confidence: 0.85,
        sure: true,
        model: Some("gemini-2.5-flash".into()),
        ..ThreadTriage::default()
    });
    let back_full = round_trip(&with_full);
    assert_eq!(back_full.triage, with_full.triage);
}

#[test]
fn ai_provider_config_and_triage_control_dtos_round_trip() {
    assert_eq!(DEFAULT_DAILY_TOKEN_CAP, 150_000);

    let providers = [
        (AiProviderId::Gemini, "gemini", true, Some("GEMINI_API_KEY")),
        (AiProviderId::Anthropic, "anthropic", true, Some("ANTHROPIC_API_KEY")),
        (AiProviderId::OpenAi, "open_ai", true, Some("OPENAI_API_KEY")),
        (AiProviderId::OpenRouter, "open_router", true, Some("OPENROUTER_API_KEY")),
        (AiProviderId::Ollama, "ollama", false, None),
        (AiProviderId::OpenCode, "open_code", false, None),
        (AiProviderId::AppleIntelligence, "apple_intelligence", false, None),
    ];
    assert_eq!(AiProviderId::ALL.len(), providers.len());
    for (p, slug, needs_key, env_var) in providers {
        assert_eq!(p.slug(), slug);
        assert_eq!(AiProviderId::from_slug(slug), Some(p));
        assert_eq!(serde_json::to_string(&p).unwrap(), format!("\"{slug}\""));
        assert_eq!(round_trip(&p), p);
        assert_eq!(p.needs_key(), needs_key);
        assert_eq!(p.env_var(), env_var);
        assert!(!p.label().is_empty());
        if p != AiProviderId::OpenCode {
            assert!(!p.default_triage_model().is_empty());
            assert!(!p.default_chat_model().is_empty());
        }
    }
    // Provider aliases.
    for (alias, expected) in [
        ("openai", AiProviderId::OpenAi),
        ("openrouter", AiProviderId::OpenRouter),
        ("opencode", AiProviderId::OpenCode),
    ] {
        assert_eq!(AiProviderId::from_slug(alias), Some(expected));
        assert_eq!(serde_json::from_str::<AiProviderId>(&format!("\"{alias}\"")).unwrap(), expected);
    }

    // AiConfigView default & round-trip (no key material field).
    let cfg = AiConfigView::default();
    assert_eq!(cfg.provider, AiProviderId::Gemini);
    assert_eq!(cfg.daily_token_cap, DEFAULT_DAILY_TOKEN_CAP);
    assert_eq!(cfg.daily_tokens_used, 0);
    assert!(!cfg.auto_triage, "background AI is opt-in");
    assert_eq!(cfg.key_source, KeySource::None);
    let cfg_json = serde_json::to_string(&cfg).unwrap();
    assert!(!cfg_json.contains("\"api_key\""));
    assert!(!cfg_json.contains("\"secret\""));
    assert_eq!(round_trip(&cfg), cfg);

    let custom_cfg = AiConfigView {
        provider: AiProviderId::OpenAi,
        triage_model: "gpt-5-mini".into(),
        chat_model: "gpt-5".into(),
        triage_reasoning: ReasoningLevel::Low,
        chat_reasoning: ReasoningLevel::High,
        custom_base_url: Some("https://proxy.example.test/v1".into()),
        auto_triage: false,
        daily_token_cap: 250_000,
        daily_tokens_used: 12_345,
        key_source: KeySource::Keychain,
        personal_context: "I lead engineering at Fieldnote.".into(),
        catchup_scope: TriageCatchupScope::Last30Days,
        disabled_accounts: std::collections::BTreeSet::from(["acct-archive".to_owned()]),
        off: true,
        ready: Some(false),
        writes: Some(false),
        answers: Some(false),
        phone_may_change: true,
        reader: Some(inbox_api::triage::MailReader::Host("proxy.example.test".into())),
        what_is_sent: Some("New mail is sent to proxy.example.test for sorting.".into()),
    };
    assert_eq!(round_trip(&custom_cfg), custom_cfg);

    // Backwards-compatible deserialization of older AiConfigView JSON without Pass 3 / reasoning fields.
    let legacy_cfg: AiConfigView = serde_json::from_str(
        r#"{"provider":"gemini","triage_model":"gemini-2.5-flash","chat_model":"gemini-2.5-pro","auto_triage":true,"daily_token_cap":150000,"daily_tokens_used":0,"key_source":"none"}"#,
    )
    .expect("legacy AiConfigView deserializes");
    assert_eq!(legacy_cfg.personal_context, "");
    assert_eq!(legacy_cfg.catchup_scope, TriageCatchupScope::ActiveAnd14Days);
    assert!(legacy_cfg.disabled_accounts.is_empty());
    // What a phone needs beside it is left out where nobody said it: an older one passes over it.
    assert_eq!((legacy_cfg.ready, legacy_cfg.phone_may_change, &legacy_cfg.reader, &legacy_cfg.what_is_sent), (None, false, &None, &None));
    // An AI somebody has on stays on, and one that is on isn't sent as anything new.
    assert!(!legacy_cfg.off && !serde_json::to_string(&legacy_cfg).unwrap().contains("\"off\""));
    assert_eq!(legacy_cfg.triage_reasoning, ReasoningLevel::Auto);
    assert_eq!(legacy_cfg.chat_reasoning, ReasoningLevel::Auto);

    for ks in [KeySource::None, KeySource::Env, KeySource::Keychain] {
        assert_eq!(round_trip(&ks), ks);
    }

    // AiConfigPatch partial deserialization & skip_serializing_if.
    let empty_patch: AiConfigPatch = serde_json::from_str("{}").unwrap();
    assert_eq!(empty_patch, AiConfigPatch::default());
    assert_eq!(serde_json::to_string(&empty_patch).unwrap(), "{}");

    let patch = AiConfigPatch {
        provider: Some(AiProviderId::Anthropic),
        triage_model: Some("claude-haiku-4-5".into()),
        chat_model: None,
        triage_reasoning: Some(ReasoningLevel::Off),
        chat_reasoning: Some(ReasoningLevel::High),
        custom_base_url: None,
        clear_custom_base_url: true,
        auto_triage: Some(true),
        from_now: true,
        daily_token_cap: Some(300_000),
        personal_context: Some("Prefer concise replies.".into()),
        catchup_scope: Some(TriageCatchupScope::Last90Days),
        set_account_enabled: Some(("work".into(), false)),
        off: Some(false),
        shown_company: Some("Anthropic".into()),
    };
    assert_eq!(round_trip(&patch), patch);

    // Control & status DTOs.
    let fb = TriageFeedback {
        thread_key: Key::new("acct1", "c1"),
        bucket: Some(SidebarBucket::Home),
        section: Some(HomeSection::WaitingOn),
        treatment: Some(Treatment::Full),
        remember_sender: true,
    };
    assert_eq!(round_trip(&fb), fb);

    let status = TriageStatus {
        active: true,
        pending_count: 14,
        completed_count: 230,
        paused: false,
        daily_tokens_used: 42_000,
        daily_token_cap: 150_000,
        total_count: 250,
        triaged_count: 230,
        untriaged_count: 20,
        failed_count: 2,
        auto_catchup_enabled: true,
        in_flight_mode: Some(TriageRunMode::CatchUp),
        in_flight_done: 6,
        in_flight_total: 20,
        last_run_summary: Some("Triaged 18 threads".into()),
        reason: None,
        scope_counts: TriageScopeCounts {
            active_14d: 25,
            last_30d: 40,
            last_90d: 90,
            everything: 250,
            active_14d_untriaged: 4,
            last_30d_untriaged: 8,
            last_90d_untriaged: 12,
            everything_untriaged: 20,
        },
        sorted_again: Some(SortedAgain { at_ms: 9, came: 1, left: 18, came_keys: vec![inbox_api::Key::new("work", "c1")], to_updates: 16, done: true }),
    };
    assert_eq!(round_trip(&status), status);
    assert_eq!(status.scope_counts.total_for(TriageCatchupScope::ActiveAnd14Days), 25);
    assert_eq!(status.scope_counts.untriaged_for(TriageCatchupScope::Everything), 20);

    // Backwards-compatible deserialization of older TriageStatus JSON without new fields.
    let legacy_status: TriageStatus = serde_json::from_str(
        r#"{"active":false,"pending_count":3,"completed_count":10,"paused":false,"daily_tokens_used":100,"daily_token_cap":150000}"#,
    )
    .expect("legacy TriageStatus deserializes");
    assert!(legacy_status.auto_catchup_enabled);
    assert_eq!(legacy_status.total_count, 0);
    assert_eq!(legacy_status.triaged_count, 0);
    assert_eq!(legacy_status.untriaged_count, 0);
    assert_eq!(legacy_status.failed_count, 0);
    assert_eq!(legacy_status.in_flight_mode, None);
    assert_eq!(legacy_status.last_run_summary, None);
    assert_eq!(legacy_status.reason, None);

    let progress = TriageProgress {
        active: false,
        pending: 0,
        done: 50,
        paused: true,
        reason: Some("budget".into()),
        triage_rev: 99,
        total_count: 60,
        triaged_count: 50,
        untriaged_count: 10,
        failed_count: 1,
        in_flight_mode: Some(TriageRunMode::RetriageAll),
        in_flight_done: 50,
        in_flight_total: 60,
        last_run_summary: Some("Paused on budget".into()),
        settings: u64::MAX,
    };
    assert_eq!(round_trip(&progress), progress);

    // Backwards-compatible deserialization of older TriageProgress JSON without new fields.
    let legacy_progress: TriageProgress =
        serde_json::from_str(r#"{"active":true,"pending":4,"done":9,"paused":false,"triage_rev":11}"#)
            .expect("legacy TriageProgress deserializes");
    assert_eq!((legacy_progress.total_count, legacy_progress.settings), (0, 0));
    assert_eq!(legacy_progress.in_flight_mode, None);
    assert_eq!(legacy_progress.last_run_summary, None);

    // TriageRunMode, TriageRunOutcome, and model discovery DTOs.
    for (mode, wire) in [(TriageRunMode::CatchUp, "\"catch_up\""), (TriageRunMode::RetriageAll, "\"retriage_all\"")] {
        assert_eq!(serde_json::to_string(&mode).unwrap(), wire);
        assert_eq!(round_trip(&mode), mode);
    }
    let run_outcome = TriageRunOutcome {
        mode: TriageRunMode::CatchUp,
        enqueued: 12,
        skipped: 40,
        already_running: false,
        demo: false,
        summary: Some("Queued 12 untriaged threads".into()),
    };
    assert_eq!(round_trip(&run_outcome), run_outcome);

    for (src, wire) in [
        (AiModelsSource::Live, "\"live\""),
        (AiModelsSource::Cached, "\"cached\""),
        (AiModelsSource::Defaults, "\"defaults\""),
    ] {
        assert_eq!(serde_json::to_string(&src).unwrap(), wire);
        assert_eq!(round_trip(&src), src);
    }
    let models_list = AiModelsList {
        provider: AiProviderId::Gemini,
        models: AiProviderId::Gemini.default_models(),
        source: AiModelsSource::Live,
        fetched_ms: Some(1_760_000_000_000),
        error: None,
    };
    assert_eq!(round_trip(&models_list), models_list);

    let test_res = AiProviderTestResult {
        provider: AiProviderId::Anthropic,
        ok: true,
        model: Some("claude-haiku-4-5".into()),
        latency_ms: Some(184),
        message: "Connected".into(),
    };
    assert_eq!(round_trip(&test_res), test_res);

    let draft = AiDraft {
        text: "Sounds great, see you Thursday.".into(),
        model: Some("claude-sonnet-4-5".into()),
        problem: None,
    };
    assert_eq!(round_trip(&draft), draft);
}

#[test]
fn ai_chat_scope_messages_sessions_and_events_round_trip() {
    // AiChatScope adjacent tagging (`kind` / `value`).
    let scopes = [
        (AiChatScope::AllMail, r#"{"kind":"all_mail"}"#),
        (
            AiChatScope::PinnedThread(Key::new("a1", "c9")),
            r#"{"kind":"pinned_thread","value":{"account":"a1","id":"c9"}}"#,
        ),
        (AiChatScope::FollowOpen(None), r#"{"kind":"follow_open","value":null}"#),
        (
            AiChatScope::FollowOpen(Some(Key::new("a1", "c2"))),
            r#"{"kind":"follow_open","value":{"account":"a1","id":"c2"}}"#,
        ),
        (AiChatScope::Bucket(SidebarBucket::ReceiptsRecords), r#"{"kind":"bucket","value":"receipts_records"}"#),
    ];
    for (scope, expected_json) in scopes {
        assert_eq!(serde_json::to_string(&scope).unwrap(), expected_json);
        assert_eq!(round_trip(&scope), scope);
    }

    // AiChatMessageStatus slugs and fallback.
    for (st, slug) in [
        (AiChatMessageStatus::Streaming, "streaming"),
        (AiChatMessageStatus::Done, "done"),
        (AiChatMessageStatus::Cancelled, "cancelled"),
        (AiChatMessageStatus::Failed, "failed"),
    ] {
        assert_eq!(st.slug(), slug);
        assert_eq!(AiChatMessageStatus::from_slug(slug), st);
        assert_eq!(round_trip(&st), st);
    }
    assert_eq!(AiChatMessageStatus::from_slug("unknown_status"), AiChatMessageStatus::Done);

    let citation = AiCitation {
        index: 1,
        thread_key: Key::new("acct1", "c7"),
        message_id: Some("e-12".into()),
        sender: "United Airlines".into(),
        subject: "Flight confirmation".into(),
        date_label: "Dec 12".into(),
        quote: "Departs SFO at 10:15 AM".into(),
        read_in_part: false,
    };
    let proposal = AiProposedAction {
        id: "prop-1".into(),
        label: "Archive 3 newsletters".into(),
        detail: "Move 3 threads out of Inbox".into(),
        affected_count: 3,
        tainted: true,
        executed: false,
        thread_key: Some(Key::new("acct1", "c7")),
        action: SuggestedAction::new("act-a", ActionKind::Archive, ActionSlot::ReaderAction, "Archive"),
    };
    let msg = AiChatMessage {
        id: "msg-2".into(),
        session_id: "sess-1".into(),
        role: AiChatRole::Assistant,
        text: "Your flight leaves at 10:15 AM [1].".into(),
        scope: AiChatScope::PinnedThread(Key::new("acct1", "c7")),
        citations: vec![citation.clone()],
        proposals: vec![proposal.clone()],
        status: AiChatMessageStatus::Done,
        created_ms: 1_760_000_123_000,
        model: Some("gemini-2.5-pro".into()),
        stays_here: false,
    };
    assert_eq!(round_trip(&msg), msg);

    let sess = AiChatSession {
        id: "sess-1".into(),
        title: "Flight info".into(),
        created_ms: 1_760_000_000_000,
        updated_ms: 1_760_000_123_000,
        message_count: 2,
        scope: AiChatScope::AllMail,
        preview: "Your flight leaves at 10:15 AM [1].".into(),
    };
    assert_eq!(round_trip(&sess), sess);

    let req = AiChatRequest {
        session_id: Some("sess-1".into()),
        text: "When do I fly?".into(),
        scope: AiChatScope::FollowOpen(Some(Key::new("acct1", "c7"))),
    };
    assert_eq!(round_trip(&req), req);

    let started = AiChatStarted { run_id: "run-42".into(), session_id: "sess-1".into() };
    assert_eq!(round_trip(&started), started);

    // Every AiChatEvent variant: serde tag "type", seq(), is_terminal().
    let events = [
        (AiChatEvent::Step { seq: 0, label: "Searching your mail".into() }, "step", 0, false),
        (AiChatEvent::Token { seq: 1, text: "Your flight ".into() }, "token", 1, false),
        (AiChatEvent::Citation { seq: 2, citation }, "citation", 2, false),
        (AiChatEvent::Proposal { seq: 3, proposal }, "proposal", 3, false),
        (AiChatEvent::Done { seq: 4, message_id: "msg-2".into() }, "done", 4, true),
        (
            AiChatEvent::Error { seq: 5, code: "budget".into(), message: "Daily cap reached".into() },
            "error",
            5,
            true,
        ),
        (AiChatEvent::Cancelled { seq: 6 }, "cancelled", 6, true),
    ];
    for (ev, tag, seq, terminal) in events {
        assert_eq!(ev.seq(), seq);
        assert_eq!(ev.is_terminal(), terminal);
        let json = serde_json::to_string(&ev).unwrap();
        assert!(json.contains(&format!("\"type\":\"{tag}\"")), "expected tag {tag} in {json}");
        assert_eq!(round_trip(&ev), ev);
    }
}

#[test]
fn server_message_unknown_forward_compat_and_aplos_wire_frames() {
    assert_eq!(PROTOCOL, 1);

    // S0 #1 / E1: Unknown future frame types deserialize to ServerMessage::Unknown instead of failing.
    let future_frames = [
        r#"{"type":"future_ai_metric","tokens":999,"nested":{"a":[1,2,3]}}"#,
        r#"{"type":"triage_v2_batch"}"#,
        r#"{"type":"experimental_stream","payload":"hello"}"#,
    ];
    for raw in future_frames {
        let msg: ServerMessage = serde_json::from_str(raw).expect("unknown server frame parses");
        assert!(matches!(msg, ServerMessage::Unknown), "expected Unknown for {raw}");
    }

    // Event -> ServerMessage conversions & wire round-trips.
    let progress_ev = Event::TriageProgress(TriageProgress {
        active: true,
        pending: 5,
        done: 12,
        paused: false,
        reason: None,
        triage_rev: 8,
        ..TriageProgress::default()
    });
    let sm = ServerMessage::from(progress_ev);
    let back: ServerMessage = serde_json::from_str(&serde_json::to_string(&sm).unwrap()).unwrap();
    assert!(matches!(back, ServerMessage::TriageProgress { progress } if progress.active && progress.pending == 5 && progress.triage_rev == 8));

    let chat_ev = Event::AiChat {
        run_id: "run-9".into(),
        event: AiChatEvent::Token { seq: 2, text: "Hello".into() },
    };
    let sm = ServerMessage::from(chat_ev);
    let back: ServerMessage = serde_json::from_str(&serde_json::to_string(&sm).unwrap()).unwrap();
    assert!(matches!(
        back,
        ServerMessage::AiChat { ref run_id, event: AiChatEvent::Token { seq: 2, ref text } }
            if run_id == "run-9" && text == "Hello"
    ));

    let notice_ev = Event::Notice(Notice::Triage {
        rev: 42,
        updated: vec![Key::new("acct1", "c1"), Key::new("acct1", "c2")],
    });
    let sm = ServerMessage::from(notice_ev);
    let back: ServerMessage = serde_json::from_str(&serde_json::to_string(&sm).unwrap()).unwrap();
    assert!(matches!(
        back,
        ServerMessage::Notice { notice: Notice::Triage { rev: 42, ref updated } } if updated.len() == 2
    ));

    // All Aplos Answer variants round-trip through ServerMessage::Reply.
    let answers: Vec<Answer> = vec![
        Answer::Configured,
        Answer::AiConfig(AiConfigView::default()),
        Answer::AiTestResult(AiProviderTestResult {
            provider: AiProviderId::Gemini,
            ok: true,
            model: Some("gemini-2.5-flash".into()),
            latency_ms: Some(120),
            message: "Connected".into(),
        }),
        Answer::AiModels(AiModelsList {
            provider: AiProviderId::Gemini,
            models: AiProviderId::Gemini.default_models(),
            source: AiModelsSource::Defaults,
            fetched_ms: None,
            error: None,
        }),
        Answer::TriageStatus(TriageStatus {
            active: false,
            pending_count: 0,
            completed_count: 10,
            paused: false,
            daily_tokens_used: 500,
            daily_token_cap: DEFAULT_DAILY_TOKEN_CAP,
            ..TriageStatus::default()
        }),
        Answer::TriageRun(TriageRunOutcome {
            mode: TriageRunMode::CatchUp,
            enqueued: 5,
            skipped: 20,
            already_running: false,
            demo: true,
            summary: Some("Caught up 5 threads".into()),
        }),
        Answer::TriageRules(vec![TriageSenderRuleView {
            account: "acct1".into(),
            sender: "news@example.com".into(),
            shape: String::new(),
            bucket: SidebarBucket::Newsletters,
            section: None,
            source: "user".into(),
            hits: 4,
            updated_ms: 1_760_000_000_000,
        }]),
        Answer::AiChatStarted(AiChatStarted { run_id: "r1".into(), session_id: "s1".into() }),
        Answer::AiChatSessions(vec![AiChatSession {
            id: "s1".into(),
            title: "Trip".into(),
            ..AiChatSession::default()
        }]),
        Answer::AiChatMessages(vec![AiChatMessage {
            id: "m1".into(),
            session_id: "s1".into(),
            role: AiChatRole::User,
            text: "Hi".into(),
            ..AiChatMessage::default()
        }]),
        Answer::AiDraft(AiDraft { text: "Sure!".into(), model: None, problem: None }),
        Answer::AiRecentSearches(vec![RecentSearchItem {
            thread_key: Key::new("acct1", "c1"),
            sender_name: "Priya".into(),
            sender_address: Some("priya@fieldnote.example".into()),
            subject: "Q3 Budget".into(),
            preview: "Option B approved".into(),
            touched_ms: 1_760_000_000_000,
        }]),
        Answer::SearchPage(SearchPage {
            revision: 1,
            top: 0,
            total: 0,
            more: false,
            indexing: 0,
            next: None,
            hits: vec![],
            changed: false,
            rejected: vec![],
            entities: vec![],
            ranked: true,
        }),
    ];
    for (idx, ans) in answers.into_iter().enumerate() {
        let reply = ServerMessage::Reply { id: idx as u64 + 1, result: Ok(ans) };
        let json = serde_json::to_string(&reply).expect("serialize reply");
        let parsed: ServerMessage = serde_json::from_str(&json).expect("deserialize reply");
        assert!(matches!(parsed, ServerMessage::Reply { id, result: Ok(_) } if id == idx as u64 + 1));
    }
}

#[test]
fn aplos_command_lane_classification_agent_forbidden_and_wire_round_trip() {
    let key = Key::new("acct1", "c1");
    // Exact frozen Wave A command table:
    // (name, command, local_only, portable, server_scoped, is_read, is_ui_read, agent_forbidden)
    let table: Vec<(&str, Command, bool, bool, bool, bool, bool, bool)> = vec![
        ("AiSubscribe", Command::AiSubscribe, false, true, false, false, false, false),
        ("AiConfigGet", Command::AiConfigGet, false, true, false, false, false, false),
        (
            "AiConfigSet",
            Command::AiConfigSet(AiConfigPatch::default()),
            true,
            false,
            false,
            false,
            false,
            true,
        ),
        (
            "AiKeySet",
            Command::AiKeySet {
                provider: AiProviderId::Anthropic,
                key: Zeroizing::new("sk-ant-secret-key-do-not-log".into()),
            },
            true,
            false,
            false,
            false,
            false,
            true,
        ),
        (
            "AiKeyClear",
            Command::AiKeyClear { provider: AiProviderId::Anthropic },
            true,
            false,
            false,
            false,
            false,
            true,
        ),
        (
            "AiTestProvider",
            Command::AiTestProvider { provider: AiProviderId::Gemini },
            true,
            false,
            false,
            false,
            false,
            false,
        ),
        (
            "AiFetchModels",
            Command::AiFetchModels { provider: AiProviderId::Gemini, force_refresh: true },
            true,
            false,
            false,
            false,
            false,
            false,
        ),
        ("TriageStatus", Command::TriageStatus, false, true, false, false, false, false),
        ("TriageTotals", Command::TriageTotals, false, true, false, false, false, false),
        (
            "TriageRunInbox",
            Command::TriageRunInbox { mode: TriageRunMode::CatchUp, scope: Some(TriageCatchupScope::Last30Days) },
            false,
            false,
            false,
            false,
            false,
            false,
        ),
        (
            "TriageListRules",
            Command::TriageListRules,
            false,
            false,
            false,
            true,
            false,
            false,
        ),
        (
            "TriageDeleteRule",
            Command::TriageDeleteRule {
                account: "acct1".into(),
                sender: "news@example.com".into(),
                shape: String::new(),
            },
            false,
            false,
            false,
            false,
            false,
            false,
        ),
        (
            "TriageRetriage",
            Command::TriageRetriage { thread_keys: vec![key.clone()], force: true },
            false,
            false,
            false,
            false,
            false,
            false,
        ),
        (
            "TriageFile",
            Command::TriageFile(TriageFile { keys: vec![key.clone()], to: TriagePlace { bucket: Some(SidebarBucket::Newsletters), section: None }, remember_sender: true }),
            false,
            false,
            false,
            false,
            false,
            false,
        ),
        (
            "TriageTakeBack",
            Command::TriageTakeBack(TriageTakeBack {
                from: TriagePlace { bucket: Some(SidebarBucket::Newsletters), section: None },
                moves: vec![TriageMoveBack { key: key.clone(), to: TriagePlace::default(), treatment: None }],
                rule: Some(TriageRuleBack {
                    account: "acct1".into(),
                    sender: "news@example.com".into(),
                    was: Some(TriageRuleWas { job: None, place: TriagePlace { bucket: None, section: Some(HomeSection::Updates) }, treatment: None, source: "user".into(), hits: 3 }),
                }),
            }),
            false,
            false,
            false,
            false,
            false,
            false,
        ),
        (
            "TriageFeedback",
            Command::TriageFeedback(TriageFeedback {
                thread_key: key.clone(),
                bucket: Some(SidebarBucket::Newsletters),
                section: None,
                treatment: None,
                remember_sender: false,
            }),
            false,
            false,
            false,
            false,
            false,
            false,
        ),
        (
            "TriageRecordSignal",
            Command::TriageRecordSignal { thread_key: key.clone(), signal: "see_full".into() },
            false,
            false,
            false,
            false,
            false,
            false,
        ),
        (
            "TriageDismissAction",
            Command::TriageDismissAction { thread_key: key.clone(), action_id: "act-1".into() },
            false,
            true,
            false,
            false,
            false,
            false,
        ),
        (
            "TriageMarkActionExecuted",
            Command::TriageMarkActionExecuted { thread_key: key.clone(), action_id: "act-1".into() },
            false,
            true,
            false,
            false,
            false,
            false,
        ),
        (
            "AiChatSend",
            Command::AiChatSend(AiChatRequest {
                session_id: None,
                text: "Summarize unread".into(),
                scope: AiChatScope::AllMail,
            }),
            false,
            false,
            false,
            false,
            false,
            false,
        ),
        (
            "AiChatCancel",
            Command::AiChatCancel { run_id: "run-1".into() },
            false,
            false,
            true,
            false,
            false,
            false,
        ),
        ("AiChatSessions", Command::AiChatSessions, false, true, false, false, false, false),
        (
            "AiChatLoad",
            Command::AiChatLoad { session_id: "s1".into() },
            false,
            true,
            false,
            false,
            false,
            false,
        ),
        (
            "AiChatDelete",
            Command::AiChatDelete { session_id: "s1".into() },
            false,
            true,
            false,
            false,
            false,
            false,
        ),
        (
            "AiDraftReply",
            Command::AiDraftReply {
                thread_key: key.clone(),
                instruction: Some("Keep it brief".into()),
                tone: Some("warm".into()),
            },
            false,
            false,
            false,
            false,
            false,
            false,
        ),
        (
            "AiComposeFromNotes",
            Command::AiComposeFromNotes {
                thread_key: Some(key.clone()),
                account: None,
                notes: "confirm Tuesday 2pm and ask for agenda".into(),
                tone: DraftTone::Concise,
                subject: Some("Tuesday sync".into()),
                recipient: Some("priya@fieldnote.example".into()),
            },
            false,
            false,
            false,
            false,
            false,
            false,
        ),
        (
            "AiUnifiedSearch",
            Command::AiUnifiedSearch { query: "acme invoice".into(), limit: 20 },
            false,
            true,
            false,
            true,
            true,
            false,
        ),
        (
            "AiRecentSearches",
            Command::AiRecentSearches,
            false,
            true,
            false,
            true,
            false,
            false,
        ),
        (
            "AiRecordRecentSearch",
            Command::AiRecordRecentSearch(RecentSearchItem {
                thread_key: key,
                sender_name: "Priya".into(),
                sender_address: Some("priya@fieldnote.example".into()),
                subject: "Q3 Budget".into(),
                preview: "Option B approved".into(),
                touched_ms: 1_760_000_000_000,
            }),
            false,
            false,
            false,
            false,
            false,
            false,
        ),
    ];

    assert_eq!(table.len(), 29, "all 29 Aplos commands accounted for");

    for (name, cmd, local_only, portable, server_scoped, is_read, is_ui_read, agent_forbidden) in table {
        assert_eq!(cmd.local_only(), local_only, "{name}.local_only()");
        assert_eq!(cmd.portable(), portable, "{name}.portable()");
        assert_eq!(cmd.server_scoped(), server_scoped, "{name}.server_scoped()");
        assert_eq!(cmd.is_read(), is_read, "{name}.is_read()");
        assert_eq!(cmd.is_ui_read(), is_ui_read, "{name}.is_ui_read()");
        assert_eq!(cmd.agent_forbidden(), agent_forbidden, "{name}.agent_forbidden()");

        // Verify misaddressed() agrees with portable() / server_scoped().
        let other_server = misaddressed(Some("srv-other"), None, Some("srv-here"), &cmd);
        if server_scoped || !portable {
            assert_eq!(other_server, Some(Fault::Stale), "{name} addressed to another server should be Stale");
        } else {
            assert_eq!(other_server, None, "{name} is portable across servers");
        }
        assert_eq!(misaddressed(Some("srv-here"), None, Some("srv-here"), &cmd), None);

        // Verify ClientMessage Debug never leaks secret key payloads.
        let msg = ClientMessage::new(7, cmd);
        let dbg = format!("{msg:?}");
        assert!(!dbg.contains("sk-ant-secret-key-do-not-log"), "Debug leaked secret for {name}");

        // Verify ClientMessage JSON round-trip.
        let json = serde_json::to_string(&msg).expect("serialize ClientMessage");
        let parsed: ClientMessage = serde_json::from_str(&json).expect("deserialize ClientMessage");
        assert_eq!(parsed.id, 7);
        assert_eq!(parsed.command.local_only(), local_only);
        assert_eq!(parsed.command.portable(), portable);
        assert_eq!(parsed.command.agent_forbidden(), agent_forbidden);
    }

    // Representative non-Aplos commands are not agent_forbidden.
    assert!(!Command::Directory.agent_forbidden());
    assert!(!Command::Search("hi".into()).agent_forbidden());
}

#[test]
fn ai_provider_model_validation_and_legacy_proposal_compat() {
    // Older AiProposedAction JSON without `thread_key` deserializes with `thread_key: None`.
    let legacy_prop: AiProposedAction = serde_json::from_str(
        r#"{
            "id": "p-old",
            "label": "Archive",
            "detail": "Archive 1 thread",
            "affected_count": 1,
            "tainted": false,
            "action": {"id":"act-1","kind":"archive","slot":"reader_action","label":"Archive"}
        }"#,
    )
    .expect("legacy AiProposedAction parses");
    assert_eq!(legacy_prop.thread_key, None);

    // Every provider rejects cross-provider model ids and path/query injection.
    assert!(!AiProviderId::Gemini.model_matches("claude-sonnet-4-5"));
    assert!(!AiProviderId::Gemini.model_matches("google/gemini-2.5-flash"));
    assert!(AiProviderId::Gemini.model_matches("gemini-2.5-flash"));
    assert_eq!(AiProviderId::Gemini.normalize_model("claude-sonnet-4-5", false), "gemini-3.5-flash-lite");
    assert_eq!(AiProviderId::Gemini.normalize_model("google/gemini-2.5-flash", true), "gemini-4-hydrogen");

    assert!(!AiProviderId::Anthropic.model_matches("gemini-2.5-flash"));
    assert!(!AiProviderId::Anthropic.model_matches("gpt-5"));
    assert!(AiProviderId::Anthropic.model_matches("claude-sonnet-4-5"));
    assert_eq!(AiProviderId::Anthropic.normalize_model("gpt-5", true), "claude-sonnet-5-6");

    assert!(!AiProviderId::OpenAi.model_matches("claude-sonnet-4-5"));
    assert!(!AiProviderId::OpenAi.model_matches("gemini-2.5-flash"));
    assert!(AiProviderId::OpenAi.model_matches("gpt-5-mini"));
    assert_eq!(AiProviderId::OpenAi.normalize_model("gemini-2.5-flash", false), "gpt-6-luna");

    assert!(!AiProviderId::OpenRouter.model_matches("gemini-2.5-flash"));
    assert!(!AiProviderId::OpenRouter.model_matches("claude-sonnet-4-5"));
    assert!(AiProviderId::OpenRouter.model_matches("google/gemini-2.5-flash"));
    assert_eq!(AiProviderId::OpenRouter.normalize_model("gemini-2.5-flash", false), "anthropic/claude-haiku-5.5");

    assert!(!AiProviderId::Ollama.model_matches("claude-sonnet-4-5"));
    assert!(!AiProviderId::Ollama.model_matches("gpt-5"));
    assert!(!AiProviderId::Ollama.model_matches("gemini-2.5-flash"));
    assert!(AiProviderId::Ollama.model_matches("llama3.2:latest"));
    assert!(AiProviderId::Ollama.model_matches("hf.co/bartowski/model:Q4_K_M"));

    assert!(AiProviderId::OpenCode.model_matches(""));
    assert!(AiProviderId::OpenCode.model_matches("provider/model"));

    for p in AiProviderId::ALL {
        for injected in ["../foo", "models/../../etc", "foo?key=x", "foo#frag", "bad model", "a\tb", "a\nb"] {
            assert!(!p.model_matches(injected), "{p:?} must reject {injected:?}");
        }
    }
}

#[test]
fn pass3_catchup_scope_rules_draft_tone_recent_search_and_waiting_overdue() {
    // TriageCatchupScope days, labels, defaults, and serde round-trip.
    assert_eq!(TriageCatchupScope::default(), TriageCatchupScope::ActiveAnd14Days);
    let scopes = [
        (TriageCatchupScope::ActiveAnd14Days, "active_and14_days", Some(14), "Active inbox & last 14 days"),
        (TriageCatchupScope::Last30Days, "last30_days", Some(30), "Last 30 days"),
        (TriageCatchupScope::Last90Days, "last90_days", Some(90), "Last 90 days"),
        (TriageCatchupScope::Everything, "everything", None, "Everything"),
    ];
    assert_eq!(TriageCatchupScope::ALL.len(), scopes.len());
    for (scope, wire, days, label) in scopes {
        assert_eq!(scope.days(), days);
        assert_eq!(scope.label(), label);
        assert_eq!(serde_json::to_string(&scope).unwrap(), format!("\"{wire}\""));
        assert_eq!(round_trip(&scope), scope);
    }

    // Legacy TriageRunInbox JSON without `scope` deserializes with `scope: None`.
    let legacy_run: Command = serde_json::from_str(r#"{"TriageRunInbox":{"mode":"catch_up"}}"#).unwrap();
    assert!(matches!(legacy_run, Command::TriageRunInbox { mode: TriageRunMode::CatchUp, scope: None }));

    // DraftTone slugs, aliases, labels, and round-trip.
    assert_eq!(DraftTone::default(), DraftTone::Natural);
    for (tone, slug, label) in [
        (DraftTone::Natural, "natural", "Natural"),
        (DraftTone::Concise, "concise", "Concise"),
        (DraftTone::Warm, "warm", "Warm"),
        (DraftTone::Direct, "direct", "Direct"),
        (DraftTone::Formal, "formal", "Formal"),
    ] {
        assert_eq!(tone.slug(), slug);
        assert_eq!(tone.label(), label);
        assert_eq!(DraftTone::from_slug(slug), Some(tone));
        assert_eq!(serde_json::to_string(&tone).unwrap(), format!("\"{slug}\""));
        assert_eq!(round_trip(&tone), tone);
    }
    assert_eq!(DraftTone::from_slug("brief"), Some(DraftTone::Concise));
    assert_eq!(DraftTone::from_option(None), DraftTone::Natural);

    // TriageSenderRuleView & RecentSearchItem round-trips.
    let rule = TriageSenderRuleView {
        account: "work".into(),
        sender: "billing@stratuscloud.example".into(),
        shape: "invoice #N".into(),
        bucket: SidebarBucket::ReceiptsRecords,
        section: None,
        source: "user".into(),
        hits: 7,
        updated_ms: 1_760_000_000_000,
    };
    assert_eq!(round_trip(&rule), rule);

    let recent = RecentSearchItem {
        thread_key: Key::new("work", "aplos-stratus-invoice"),
        sender_name: "Stratus Cloud Billing".into(),
        sender_address: Some("billing@stratuscloud.example".into()),
        subject: "Unpaid invoice #INV-2026-0941".into(),
        preview: "Unpaid Stratus Cloud invoice #INV-2026-0941 for $3,420.00 is due in 3 days.".into(),
        touched_ms: 1_760_000_000_000,
    };
    assert_eq!(round_trip(&recent), recent);

    // waiting_overdue is preserved in Home::WaitingOn and cleared elsewhere on normalize().
    let overdue = ThreadTriageRow {
        job: AplosJob::Ask,
        bucket: SidebarBucket::Home,
        section: Some(HomeSection::WaitingOn),
        awaiting_reply: true,
        waiting_overdue: true,
        ..ThreadTriageRow::default()
    }
    .normalized();
    assert!(overdue.waiting_overdue);
    let json = serde_json::to_string(&overdue).unwrap();
    assert!(json.contains(r#""waiting_overdue":true"#));
    assert_eq!(round_trip(&overdue), overdue);

    let moved = ThreadTriageRow {
        section: Some(HomeSection::NeedsYou),
        waiting_overdue: true,
        ..overdue
    }
    .normalized();
    assert!(!moved.waiting_overdue);
    let moved_json = serde_json::to_string(&moved).unwrap();
    assert!(!moved_json.contains("waiting_overdue"));

    // Command::TriageHeroFacts and Answer::TriageHeroFacts match the wire contract expected by
    // mobile clients: {"TriageHeroFacts":{"thread_keys":[...]}} and [[key, hero], ...].
    let key = Key::new("work", "aplos-stratus-invoice");
    let cmd = Command::TriageHeroFacts { thread_keys: vec![key.clone()] };
    assert!(cmd.is_read());
    assert!(cmd.is_ui_read());
    assert!(cmd.portable());
    assert!(!cmd.local_only());
    assert!(!cmd.server_scoped());
    assert!(!cmd.agent_forbidden());
    let cmd_json = serde_json::to_string(&cmd).unwrap();
    assert!(cmd_json.contains(r#""TriageHeroFacts""#));
    assert!(cmd_json.contains(r#""thread_keys""#));
    let hero = HeroFact::Total {
        kind: HeroTotalKind::Invoice,
        amount: "$3,420.00".into(),
        due: None,
        reference: Some("INV-2026-0941".into()),
        link: None,
    };
    let ans = Answer::TriageHeroFacts(vec![(key, hero)]);
    let ans_val: serde_json::Value = serde_json::to_value(&ans).unwrap();
    let pairs = ans_val.get("TriageHeroFacts").and_then(|v| v.as_array()).expect("TriageHeroFacts array");
    assert_eq!(pairs.len(), 1);
    assert_eq!(pairs[0].as_array().map(|a| a.len()), Some(2));
}

/// What is said before sorting by itself is turned on names all that goes, and who gets it.
#[test]
fn what_sorting_sends_is_said_whole() {
    let with = |provider, custom_base_url: Option<&str>, catchup_scope| AiConfigView { provider, custom_base_url: custom_base_url.map(str::to_owned), catchup_scope, chat_model: String::new(), ..AiConfigView::default() };
    let (near, all) = (TriageCatchupScope::ActiveAnd14Days, TriageCatchupScope::Everything);
    let says = |c: &AiConfigView, arrivals_only| c.sorting_sends(arrivals_only, "this Mac");
    assert_eq!(says(&with(AiProviderId::Anthropic, None, near), false), "New mail, mail from the last 14 days (30 in the inbox) and older mail you scroll to are sent to Anthropic for sorting.");
    assert_eq!(says(&with(AiProviderId::Gemini, None, TriageCatchupScope::Last90Days), false), "New mail, mail from the last 90 days and older mail you scroll to are sent to Google for sorting.");
    assert_eq!(says(&with(AiProviderId::Ollama, None, all), false), "New mail and all the mail already here are read for sorting on this Mac, and nowhere else.");
    // An address of the person's own gets it, not the company.
    assert_eq!(with(AiProviderId::OpenAi, Some("https://me:x@proxy.example.com:8443/v1"), near).sent_to().as_deref(), Some("proxy.example.com"));
    assert_eq!(with(AiProviderId::Ollama, Some("http://192.168.1.4:11434"), near).sent_to().as_deref(), Some("192.168.1.4"));
    for here in ["http://localhost:11434", "http://127.0.0.1:11434/", "http://[::1]:11434"] {
        assert_eq!(with(AiProviderId::Ollama, Some(here), near).sent_to(), None, "{here}");
    }
    // OpenCode's free models read mail as it comes in; one that writes suggests replies as well.
    let open = with(AiProviderId::OpenCode, None, near);
    assert_eq!(says(&open, true), "New mail is sent to OpenCode for sorting.");
    assert!(says(&AiConfigView { chat_model: "mine/plain-1".into(), ..open }, true).ends_with("Opening a mail that asks you something sends it too, to suggest replies."));
}

/// Who gets the mail, in the form a phone reads.
#[test]
fn who_gets_the_mail_travels_as_the_phone_reads_it() {
    use inbox_api::triage::MailReader;
    for (reader, json, shown) in [
        (MailReader::Company("Anthropic".into()), r#"{"company":"Anthropic"}"#, "Anthropic"),
        (MailReader::Host("box.example.com".into()), r#"{"host":"box.example.com"}"#, "box.example.com"),
        (MailReader::ThisMac, r#""ThisMac""#, "ThisMac"),
    ] {
        assert_eq!(serde_json::to_string(&reader).unwrap(), json);
        assert_eq!((round_trip(&reader), reader.shown()), (reader.clone(), shown));
    }
}

/// Another device gets what its page shows and no more: nothing the person wrote about themselves, no
/// address of their own, no models or costs, and of the key only that there is one.
#[test]
fn another_device_gets_only_what_its_page_shows() {
    use inbox_api::triage::MailReader;
    let mine = AiConfigView {
        provider: AiProviderId::OpenAi,
        triage_model: "model-one".into(),
        chat_model: "model-two".into(),
        triage_reasoning: ReasoningLevel::High,
        chat_reasoning: ReasoningLevel::High,
        custom_base_url: Some("https://me:made-up@box.example.com:8443/v1".into()),
        auto_triage: true,
        daily_token_cap: 7_777,
        daily_tokens_used: 5_555,
        key_source: KeySource::Env,
        personal_context: "I am a made-up person".into(),
        catchup_scope: TriageCatchupScope::Everything,
        disabled_accounts: ["work".to_owned()].into(),
        off: false,
        ready: Some(true),
        writes: Some(false),
        answers: Some(false),
        phone_may_change: true,
        reader: Some(MailReader::Host("box.example.com".into())),
        what_is_sent: Some("New mail is sent to box.example.com for sorting.".into()),
    };
    let told = mine.clone().for_another_device();
    let json: serde_json::Value = serde_json::to_value(&told).unwrap();
    let shown = [
        ("provider", serde_json::json!("open_ai")),
        ("auto_triage", serde_json::json!(true)),
        ("key_source", serde_json::json!("keychain")),
        ("disabled_accounts", serde_json::json!(["work"])),
        ("ready", serde_json::json!(true)),
        ("writes", serde_json::json!(false)),
        ("answers", serde_json::json!(false)),
        ("phone_may_change", serde_json::json!(true)),
        ("reader", serde_json::json!({"host": "box.example.com"})),
        ("what_is_sent", serde_json::json!("New mail is sent to box.example.com for sorting.")),
    ];
    for (name, value) in &shown {
        assert_eq!(&json[*name], value, "{name}");
    }
    let empty = serde_json::to_value(AiConfigView { provider: AiProviderId::OpenAi, triage_model: String::new(), chat_model: String::new(), daily_token_cap: 0, ..AiConfigView::default() }).unwrap();
    for (name, value) in json.as_object().unwrap() {
        assert!(shown.iter().any(|(n, _)| n == name) || *value == empty[name], "{name}: {value}");
    }
    // Who gets the mail is still said right by whoever has only this much.
    assert_eq!(told.sent_to().as_deref(), Some("box.example.com"));
    assert_eq!(AiConfigView { key_source: KeySource::None, ..mine }.for_another_device().key_source, KeySource::None);
}

/// What another device can't do: the person's Google clients, and the app's own word to its engine about
/// what it changes as a shared choice. And a choice is of the Mac that was asked, never of another.
#[test]
fn what_is_for_the_computer_itself_is_refused_to_a_phone() {
    let source = inbox_api::GoogleClientSource::Parts { client_id: "x".into(), secret: "y".into() };
    for (n, command) in [
        Command::AddGoogleClient { name: "x".into(), source, domain: None, api_base: None },
        Command::AdoptClients,
        Command::RemoveGoogleClient { client: "x".into() },
        Command::SetAutoImages(true),
        Command::SetAutoArchiveSignin(false),
    ]
    .into_iter()
    .enumerate()
    {
        assert!(command.local_only(), "{n}");
    }
    let change = Command::ChangeSharedChoices { changes: Default::default() };
    assert!(!Command::SharedChoices.local_only() && !change.local_only());
    assert!(!Command::SharedChoices.portable() && !change.portable());
}
