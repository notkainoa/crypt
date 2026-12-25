//! Whether a conversation is about something hard: a death, an illness, a break-up, a dispute at
//! law or at work, something told in confidence, a quarrel. The app brings nothing up unasked
//! there: a cheerful line, or a reminder with a date on it, that is fine over a delivery is cruel
//! over a condolence, however true it is. What the person asks for still answers.
//!
//! Rules over words, English only, on this computer. When in doubt it is: a line not shown costs
//! little.

use crate::know_text::words_of;

/// One of these is enough. A word ending in `*` stands for any that begins so.
const HARD: &[&str] = &[
    // A death.
    "funeral*", "condolence*", "passed away", "bereave*", "eulogy", "cremat*", "burial", "obituary", "order of service", "sorry for your loss", "his death", "her death", "their death", "the death of", "she died", "he died", "dying", "widow*", "in memoriam", "grief", "grieving", "mourning", "his passing", "her passing", "deepest sympathy", "with sympathy", "since we lost", "we lost the baby", "lost the baby", "lost her", "lost his",
    // An illness.
    "hospice", "palliative", "cancer", "chemo*", "tumour*", "tumor*", "biopsy", "oncolog*", "metasta*", "intensive care", "life support", "miscarr*", "stillb*", "suicid*", "self harm*", "overdose*", "dementia", "terminally", "scan results", "test results", "occupational health", "too ill", "seriously ill", "very ill", "miscarriage",
    // A break-up.
    "divorc*", "custody", "child maintenance", "child support", "co parent*", "my ex", "your ex", "ex wife", "ex husband", "broke up", "breaking up", "split up", "we re separating", "we are separating", "separation agreement", "restraining order", "both houses", "your weekend with", "my weekend with", "handover time", "joint account", "seeing someone else", "moved out",
    // At law.
    "lawsuit", "tribunal", "without prejudice", "legal action", "letter before", "court order", "court hearing", "small claims", "cease and desist", "evict*", "bailiff*", "party wall", "subpoena*", "notice to quit", "section 21", "ombudsman", "data breach", "formal notice", "deposit scheme",
    // At work.
    "redundan*", "disciplinary", "written warning", "termination of employment", "your employment", "dismissal", "gross misconduct", "laid off", "layoff*", "grievance*", "severance",
    // Told in confidence, or done to someone.
    "harass*", "bully*", "cyberbully*", "safeguarding", "whistleblow*", "assault*", "stalk*", "sexual*", "racis*", "abusive", "domestic violence", "in strict confidence",
    // Money trouble.
    "bankrupt*", "foreclos*", "repossess*", "in debt", "my debt*", "our debt*", "debt collect*", "payday loan*", "final demand", "hardship fund", "in arrears", "mortgage arrears", "food bank", "fee assistance", "hardship", "can t pay", "can t repay", "couldn t pay", "pay you back", "paying you back", "payment plan", "penalties",
    // A quarrel.
    "estranged", "furious", "never forgive", "forgive me", "how dare you", "disgusted", "ashamed", "lost my temper", "losing my temper", "snapped at you", "snapping at you", "stop emailing", "stop contacting", "don t contact me", "behind my back", "you lied",
    "formal complaint", "serious complaint", "unacceptable",
];

/// Two different ones of these are: each is ordinary alone.
const HEAVY: &[&str] = &[
    "hospital*", "surgery", "surgeon*", "post op*", "infection", "diagnos*", "ward", "treatment", "prognosis", "complication*", "symptom*", "seizure*", "stroke", "consent form", "gp", "antibiotic*", "died", "death", "ashes", "will and testament", "probate",
    "solicitor*", "lawyer*", "attorney*", "dispute*", "liable", "liability", "breach*", "compensation", "complaint*", "complain*", "negligen*", "misconduct", "warning", "hr", "appeal", "allegation*", "dismissed", "fired", "police", "incident", "confidential*", "in confidence",
    "debt*", "arrears", "overdrawn", "can t afford", "couldn t afford", "loan shark*", "owed", "apolog*", "sorry", "hurt", "upset", "angry", "anger", "trust", "betray*", "blame*", "accus*", "argument*", "row", "shouting", "resent*", "unfair", "disappointed", "crying", "cried", "tears", "ex", "separated", "separation", "maintenance payment*",
];

/// Somebody has died. A word that also says other things is left out ("dying" is a battery's too).
const DEATH: &[&str] = &[
    "funeral*", "condolence*", "passed away", "bereave*", "eulogy", "cremation", "crematorium", "obituary", "sorry for your loss", "his death", "her death", "their death", "the death of my", "the death of our", "the death of your", "the death of his", "the death of her",
    "he died", "she died", "mum died", "mom died", "dad died", "mother died", "father died", "died peacefully", "died suddenly", "died this morning", "died last night", "died yesterday", "his passing", "her passing", "in memoriam", "in loving memory", "grieving", "in mourning", "deepest sympathy", "we lost the baby", "lost the baby", "stillborn",
];

/// What a company's mail says of itself under every message ("This email and any attachments are
/// confidential. We accept no liability for any loss."): words of the law, about nothing.
fn notice(low: &str) -> bool {
    let has = |any: &[&str]| any.iter().any(|w| low.contains(w));
    has(&["intended recipient", "intended only for", "intended solely for", "legally privileged", "email in error", "e-mail in error", "message in error", "communication in error"])
        || has(&["this email", "this e-mail", "this message", "this communication", "this transmission", "any attachment"]) && has(&["confidential", "privileged", "liab", "unauthori", "prohibited"])
}

/// A text's sentences without such a notice, and what stands beside one.
fn own_words(text: &str) -> Vec<&str> {
    let mut out: Vec<&str> = Vec::new();
    let mut start = 0;
    let bytes = text.as_bytes();
    for (i, c) in text.char_indices() {
        let end = i + c.len_utf8();
        let next = bytes.get(end).copied();
        let ends = match c {
            '.' | '!' | '?' => next.is_none_or(|n| n.is_ascii_whitespace()),
            // A long line goes on in the next one, unless that is empty.
            '\n' => next == Some(b'\n') || next == Some(b'\r') || text[start..i].rsplit('\n').next().is_none_or(|line| line.trim_end().len() < 50),
            _ => false,
        };
        if ends {
            out.push(&text[start..end]);
            start = end;
        }
    }
    out.push(&text[start..]);
    // (A line's end in the middle of its words is a space there.)
    let low = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    // What a notice goes on to say comes after its start; before it, "we hold you liable" is meant.
    let mut begun = false;
    out.retain(|s| {
        let s = low(s);
        let starts = notice(&s);
        begun |= starts;
        !starts && !(begun && ["liability", "liable", "responsibility for", "unauthori"].iter().any(|w| s.contains(w)))
    });
    out
}

fn matches_at(words: &[&str], i: usize, phrase: &str) -> bool {
    phrase.split(' ').enumerate().all(|(n, p)| {
        words.get(i + n).is_some_and(|w| match p.strip_suffix('*') {
            Some(stem) => w.starts_with(stem),
            None => *w == p,
        })
    })
}

/// Whether a conversation tells of a death.
pub fn death<'a>(said: impl IntoIterator<Item = &'a str>) -> bool {
    said.into_iter().any(|text| {
        let words = words_of(text);
        let words: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
        (0..words.len()).any(|i| DEATH.iter().any(|p| matches_at(&words, i, p)))
    })
}

/// Whether what's said in a conversation (its subject, and its messages' own words) is about
/// something hard.
pub fn tender<'a>(said: impl IntoIterator<Item = &'a str>) -> bool {
    let mut heavy: Vec<&str> = Vec::new();
    for text in said.into_iter().flat_map(own_words) {
        let words = words_of(text);
        let words: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
        for i in 0..words.len() {
            if HARD.iter().chain(DEATH).any(|p| matches_at(&words, i, p)) {
                return true;
            }
            if let Some(p) = HEAVY.iter().find(|p| matches_at(&words, i, p))
                && !heavy.contains(p)
            {
                heavy.push(p);
                // Being sorry comes with much ordinary mail; it takes two others beside it.
                if heavy.iter().filter(|h| !matches!(**h, "sorry" | "apolog*")).count() >= 2 {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hard_things_are_told_from_ordinary_ones() {
        for hard in [
            "Thank you all for coming to Dad's funeral.",
            "The biopsy results are back and I start chemotherapy on Monday.",
            "Our solicitor says the custody hearing is in May.",
            "Following your disciplinary meeting, this letter is a first written warning.",
            "I'm sorry I snapped at you.",
            "She's back in hospital with an infection.",
        ] {
            assert!(tender([hard]), "{hard}");
        }
        for plain in [
            "Sorry for the delay, the report is attached.",
            "Apologies, I'll send the invoice tomorrow. Sorry again.",
            "My laptop died, so I'll reply from my phone.",
            "The confidential draft is in the folder.",
            "Happy birthday! See you at the hospital fundraiser on Friday.",
        ] {
            assert!(!tender([plain]), "{plain}");
        }
        // What stands under every mail of a company.
        for notice in [
            "Here is the draft agreement. Could you confirm by Friday? This email and any attachments are confidential. We accept no liability for any loss.",
            "Could you confirm by Friday?\n\nThis email and any attachments are confidential and may be legally\nprivileged. If you received this message in error, please tell us. We are not\nliable for any loss, and a breach of this notice is a breach of trust.",
        ] {
            assert!(!tender([notice]), "{notice}");
            assert!(tender([format!("The solicitor wrote about the dispute. {notice}").as_str()]), "what stands beside it counts");
        }
        assert!(tender(["We hold you liable for the damage, and the police have been told. This email is confidential."]), "said before the notice");
        assert!(tender(["We accept no liability for the incident."]), "without a notice it's what they say");
        assert!(tender(["Re: Tuesday", "He had the surgery this morning.", "What did the police say?"]), "across a conversation");
        assert!(!tender([]));
    }

    #[test]
    fn a_death_is_told_from_what_only_sounds_like_one() {
        for told in ["Uncle Emeka passed away at St Jude's just after four.", "The funeral is on Friday.", "I'm so sorry for your loss.", "Dad died last night.", "We are writing after the death of our colleague Ana."] {
            assert!(death([told]) && tender([told]), "{told}");
        }
        for plain in ["The battery is dying.", "Waste burial is not allowed on site.", "My laptop died this week.", "The death of the password.", "He lost his keys.", "I start chemotherapy on Monday."] {
            assert!(!death([plain]), "{plain}");
        }
    }
}
