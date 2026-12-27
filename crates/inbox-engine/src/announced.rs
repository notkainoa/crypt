//! Whether new mail is told of as a sign-in on a phone. The rule is the Mac's own (`signin_notice` in the desktop's
//! `native/watch.rs`): whoever changes one changes the other, or a code comes on one and not on the other.

use inbox_api::{Arrival, SignInFacts};
use inbox_core::signin;

/// What the list says of an arrival's conversation.
pub struct Listed<'a> {
    pub impostor: bool,
    pub subject: &'a str,
    pub preview: &'a str,
    pub date_ms: i64,
    pub facts: Option<&'a SignInFacts>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Offer {
    Code(String),
    /// Safe to open (`signin::is_safe_url`).
    Link(String),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignIn {
    pub offer: Offer,
    /// When it stops being offered (Unix ms).
    pub ends: i64,
}

/// The sign-in an arrival brings: mail nobody has to doubt, which speaks of signing in, is no alert and no
/// device's code, and still works. `code`: the arrival's, from its subject and preview.
pub fn sign_in(arrival: &Arrival, row: Option<&Listed<'_>>, now_ms: i64, code: impl Fn(&str, &str) -> Option<String>) -> Option<SignIn> {
    if arrival.held_back || row.is_some_and(|r| r.impostor) {
        return None;
    }
    let subject = if arrival.subject.trim().is_empty() { row.map_or("", |r| r.subject) } else { arrival.subject.as_str() };
    let preview = if arrival.preview.trim().is_empty() { row.map_or("", |r| r.preview) } else { arrival.preview.as_str() };
    // A row still from before this message has the last one's code, link and date.
    let row = row.filter(|r| r.date_ms >= arrival.date_ms);
    // The whole message was read for it, and its sender proven (`SignInFacts::code`): its subject and start needn't say so.
    if !signin::is_security_warning_subject(subject)
        && !row.is_some_and(|r| signin::is_security_warning_subject(r.subject))
        && let Some((r, facts)) = row.and_then(|r| Some((r, r.facts.filter(|f| !f.offers_none())?)))
        && let Some(code) = facts.code.clone()
    {
        return signin::fresh(r.date_ms, facts.expires, now_ms).then(|| SignIn { offer: Offer::Code(code), ends: signin::ends(r.date_ms, facts.expires) });
    }
    if signin::is_security_warning(subject, preview) || row.is_some_and(|r| signin::is_security_warning(r.subject, r.preview)) {
        return None;
    }
    let verified_arrival = arrival.code_verified && arrival.code_to_copy.is_some();
    if (!verified_arrival && !signin::intent(subject, preview)) || signin::asks_for_device_code(subject, preview) {
        return None;
    }
    let date_ms = row.map_or(arrival.date_ms, |r| r.date_ms);
    let facts = row.and_then(|r| r.facts);
    if facts.is_some_and(SignInFacts::offers_none) {
        return None;
    }
    let expires = facts.and_then(|f| f.expires).or_else(|| signin::lasts(preview).map(|ms| date_ms + ms));
    if !signin::fresh(date_ms, expires, now_ms) {
        return None;
    }
    let link = || {
        if arrival.security_alert || arrival.body_incomplete || facts.is_some_and(|f| f.security_alert) {
            return None;
        }
        facts.and_then(|f| f.link.clone()).or_else(|| signin::link(None, preview, arrival.address.as_deref()))
    };
    let offer = arrival
        .code_to_copy
        .as_ref()
        .filter(|_| arrival.code_verified)
        .cloned()
        .or_else(|| code(subject, preview))
        .map(Offer::Code)
        .or_else(|| link().filter(|url| signin::is_safe_url(url)).map(Offer::Link))?;
    Some(SignIn { offer, ends: signin::ends(date_ms, expires) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use inbox_api::Key;

    const NOW: i64 = 1_798_140_000_000;

    fn mail(subject: &str, preview: &str) -> Arrival {
        Arrival { seq: 1, key: Key::new("a", "t1"), message: "m1".into(), from: "Harbor".into(), address: Some("login@harbor.example".into()), subject: subject.into(), preview: preview.into(), arrived_ms: NOW, date_ms: NOW, watched: false, code_to_copy: None, code_verified: false, security_alert: false, body_incomplete: false, held_back: false }
    }
    fn listed<'a>(a: &'a Arrival, facts: Option<&'a SignInFacts>) -> Listed<'a> {
        Listed { impostor: false, subject: &a.subject, preview: &a.preview, date_ms: a.date_ms, facts }
    }
    fn offer(a: &Arrival, row: Option<&Listed<'_>>, now_ms: i64) -> Option<SignIn> {
        sign_in(a, row, now_ms, crate::ai::glance::code)
    }

    #[test]
    fn a_code_or_a_link_of_the_senders_own_is_a_sign_in() {
        let a = mail("Your login code", "Your login code is 482913. It expires in 10 minutes.");
        assert_eq!(offer(&a, Some(&listed(&a, None)), NOW), Some(SignIn { offer: Offer::Code("482913".into()), ends: NOW + 600_000 }));
        assert_eq!(offer(&a, Some(&listed(&a, None)), NOW + 600_000), None, "run out");
        // What the start shows of one is enough to say that it brings one, also where the row has the last one.
        let (half, last) = (mail("Your login code", "Your login code is 4829"), SignInFacts { code_to_copy: Some("111111".into()), ..SignInFacts::default() });
        assert!(matches!(offer(&half, Some(&listed(&half, Some(&last))), NOW), Some(SignIn { offer: Offer::Code(_), .. })));
        let (own, other) = (mail("Sign in to Harbor", "Sign in: https://harbor.example/s/abc"), mail("Sign in to Harbor", "Sign in: https://quietpost.example/s/abc"));
        assert!(matches!(offer(&own, None, NOW), Some(SignIn { offer: Offer::Link(url), .. }) if url == "https://harbor.example/s/abc"));
        assert_eq!(offer(&other, None, NOW), None, "somebody else's site");
    }

    #[test]
    fn a_code_read_from_the_whole_mail_is_one_also_when_its_start_says_nothing_of_it() {
        let a = mail("Harbor", "Hello Jordan, thanks for coming back.");
        assert_eq!(offer(&a, Some(&listed(&a, None)), NOW), None);
        let read = SignInFacts { code: Some("482913".into()), ..SignInFacts::default() };
        assert!(matches!(offer(&a, Some(&listed(&a, Some(&read))), NOW), Some(SignIn { offer: Offer::Code(code), .. }) if code == "482913"));
        // The conversation's last one, for another device, held back, or under a warning.
        assert_eq!(offer(&a, Some(&Listed { date_ms: NOW - 1, ..listed(&a, Some(&read)) }), NOW), None);
        for facts in [SignInFacts { device_code: true, ..read.clone() }, SignInFacts { held_back: true, ..read.clone() }] {
            assert_eq!(offer(&a, Some(&listed(&a, Some(&facts))), NOW), None);
        }
        let warned = mail("Security alert", "Hello Jordan.");
        assert_eq!(offer(&warned, Some(&listed(&warned, Some(&read))), NOW), None);
        assert_eq!(offer(&Arrival { held_back: true, ..a.clone() }, Some(&listed(&a, Some(&read))), NOW), None);
    }

    #[test]
    fn what_is_in_doubt_or_no_sign_in_is_none() {
        let a = mail("Your login code", "Your login code is 482913.");
        assert_eq!(offer(&a, Some(&Listed { impostor: true, ..listed(&a, None) }), NOW), None);
        let device = SignInFacts { device_code: true, ..SignInFacts::default() };
        assert_eq!(offer(&a, Some(&listed(&a, Some(&device))), NOW), None);
        let odd = SignInFacts { link: Some("https://user:pass@harbor.example/s/abc".into()), ..SignInFacts::default() };
        let link = mail("Sign in to Harbor", "Sign in with the button below.");
        assert_eq!(offer(&link, Some(&listed(&link, Some(&odd))), NOW), None, "not safe to open");
        for (subject, preview) in [("New sign-in to your account", "We noticed a new sign-in. If this wasn't you, change your password."), ("Lunch", "Friday at one?")] {
            let a = mail(subject, preview);
            assert_eq!(offer(&a, Some(&listed(&a, None)), NOW), None, "{subject}");
        }
    }
}
