//! What goes along to an AI with a request, mail above all, stands between tags of ours. Small models
//! repeat it: the tags, the mail between them, or both. None of it may reach the person, whoever answers,
//! and least of all something that can be sent. Everything an AI writes for a person comes through here:
//! an answer in Ask as it is written (`MailBlockFilter`), a text that may be sent (`to_send`: a reply, a
//! text from notes, what OpenCode writes), and the sentences of the sorting (`is_ours`).

/// What the mail stands between when it goes to the AI, as `build_chat_user_turn` writes it.
const WRAPPER: &str = "mail_sources";

/// Takes the wrapper around the mail out of what the AI says, with all it repeats of the mail in it, also
/// where that comes in pieces or is cut off. Small models often leave the end out and answer right after the
/// mail: what we sent goes, and what follows it is the answer. Some answer between the tags: that counts only
/// where nothing comes after them, as they also write there what they make of the mail.
/// A block is held back until that is known; anything else goes straight through, but for what may be the
/// beginning of one.
pub(crate) struct MailBlockFilter {
    nonce: String,
    /// The mail as it went along, each line after a line break (`squash`), and each summary by itself too.
    sent: String,
    held: String,
    /// What stood after the mail in a block that is over: the answer, if no other comes.
    between: String,
    inside: bool,
    line_start: bool,
    said: bool,
    /// Something was taken out.
    pub(crate) cut: bool,
}

/// Where a wrapper's tag stands in what is held.
enum Tag {
    Opens(usize, usize),
    Closes(usize, usize),
    /// Only its name, or the secret mark.
    Named(usize, usize),
    /// It may become one from here on.
    Maybe(usize),
    None,
}

impl MailBlockFilter {
    pub(crate) fn new(nonce: &str, sent: &str) -> Self {
        let summaries = sent.lines().filter_map(summary_text);
        let sent = sent.lines().chain(summaries).map(|l| format!("\n{}", squash(l))).collect();
        Self { nonce: nonce.to_ascii_lowercase(), sent, held: String::new(), between: String::new(), inside: false, line_start: true, said: false, cut: false }
    }

    pub(crate) fn push(&mut self, delta: &str) -> String {
        self.held.push_str(delta);
        self.go_on(false)
    }

    /// What was held back and may be shown. `ended`: it said all it had to.
    pub(crate) fn finish(&mut self, ended: bool) -> String {
        let mut out = self.go_on(true);
        if let Tag::Maybe(at) = self.tag(true)
            && (self.held[at..].starts_with('<') && self.inside || self.held.len() - at >= "<mail".len())
        {
            self.held.truncate(at);
            self.cut = true;
        }
        let held = std::mem::take(&mut self.held);
        if self.inside {
            let rest = self.after_the_mail(&held, ended).to_owned();
            self.let_out(&rest, &mut out);
        } else if ended {
            self.let_out(&held, &mut out);
        }
        let between = std::mem::take(&mut self.between);
        if ended {
            self.let_out(&between, &mut out);
        }
        out
    }

    fn go_on(&mut self, last: bool) -> String {
        let mut out = String::new();
        loop {
            let tag = self.tag(last);
            if self.inside {
                if let Tag::Named(at, end) = tag {
                    // In the middle of the mail: its end is still to come.
                    self.held.drain(at..end);
                    continue;
                }
                // Whichever comes next ends it: a model may open a second time where it means to close.
                let (Tag::Opens(at, end) | Tag::Closes(at, end)) = tag else { return out };
                self.inside = matches!(tag, Tag::Opens(..));
                let block: String = self.held.drain(..end).collect();
                let rest = self.after_the_mail(&block[..at], true);
                if !self.inside && !rest.trim().is_empty() {
                    self.between = rest.to_owned();
                }
                self.line_start = true;
                continue;
            }
            let (until, whole) = match tag {
                Tag::Opens(at, _) | Tag::Closes(at, _) | Tag::Named(at, _) => (at, true),
                Tag::Maybe(at) => (at, false),
                Tag::None => (self.held.len(), last),
            };
            let (clear, begins) = self.before_a_mail(until, whole);
            let words: String = self.held.drain(..clear).collect();
            self.let_out(&words, &mut out);
            if begins {
                (self.inside, self.cut) = (true, true);
                continue;
            }
            if clear < until {
                return out;
            }
            let (Tag::Opens(at, end) | Tag::Closes(at, end) | Tag::Named(at, end)) = tag else { return out };
            self.held.drain(..end - at);
            self.inside = matches!(tag, Tag::Opens(..));
            self.cut = true;
        }
    }

    /// The first tag held. `last`: no more comes, so one at the very end is as long as it will be.
    fn tag(&self, last: bool) -> Tag {
        // (Lowercase letters of these take as many bytes.)
        let low = self.held.to_ascii_lowercase();
        let mark = if self.nonce.is_empty() { None } else { low.find(&self.nonce) };
        let name = low.find(WRAPPER);
        if let Some(at) = name.filter(|at| mark.is_none_or(|m| *at < m)) {
            let mut end = at + WRAPPER.len() + low[at + WRAPPER.len()..].bytes().take_while(|b| b.is_ascii_alphanumeric() || *b == b'_').count();
            let (open, close) = (low[..at].ends_with('<'), low[..at].ends_with("</"));
            let at = at - usize::from(open) - 2 * usize::from(close);
            if end == low.len() && !last {
                return Tag::Maybe(at);
            }
            end += usize::from(low[end..].starts_with('>'));
            return if close { Tag::Closes(at, end) } else if open { Tag::Opens(at, end) } else { Tag::Named(at, end) };
        }
        if let Some(at) = mark {
            return Tag::Named(at, at + self.nonce.len());
        }
        let (open, close) = (format!("<{WRAPPER}"), format!("</{WRAPPER}"));
        match [open.as_str(), &close, WRAPPER, &self.nonce].into_iter().map(|t| partial_prefix_len(&low, t)).max() {
            Some(keep) if keep > 0 => Tag::Maybe(low.len() - keep),
            _ => Tag::None,
        }
    }

    /// How much of the first `until` bytes is no beginning of a mail as we sent it, and whether one begins
    /// right there: the block may be repeated without its tag. `whole`: the last line goes no further.
    /// Only what stands exactly as we write it is ours: an answer may list mails by sender and date, quote one
    /// after a bar, or draw a table or a diagram, and none of that may lose a line.
    fn before_a_mail(&self, until: usize, whole: bool) -> (usize, bool) {
        let mut at = 0;
        let mut lines = self.held[..until].split_inclusive('\n').peekable();
        while let Some(line) = lines.next() {
            let (starts, ends) = (at > 0 || self.line_start, whole || line.ends_with('\n'));
            if starts && is_head(line) {
                // What stands right under it tells.
                let under = lines.peek().copied().unwrap_or_default();
                if is_under_head(under) {
                    return (at, true);
                }
                if !whole && may_become_under_head(under) {
                    return (at, false);
                }
            } else if starts && line.starts_with(INDENTED_BAR) && (!ends || self.was_sent(line)) {
                return (at, ends);
            } else if starts && !ends && may_become_head(line) {
                return (at, false);
            }
            at += line.len();
        }
        (until, false)
    }

    /// What comes after the mail in a block. A passage from the middle of a mail's line is the mail's too, but
    /// for one that is all there is: that is an answer in the mail's own words, if it `ended`.
    fn after_the_mail<'a>(&self, block: &'a str, ended: bool) -> &'a str {
        let lines: Vec<&str> = block.split_inclusive('\n').collect();
        let ours = |l: &str| is_head(l) || is_under_head(l);
        let mail = lines.iter().rposition(|l| ours(l)).map_or(0, |n| n + 1);
        let nothing = |l: &str| l.chars().all(|c| c.is_whitespace() || c.is_ascii_digit() || matches!(c, '[' | ']' | ','));
        let from = |n: usize| lines[..n].iter().map(|l| l.len()).sum::<usize>();
        let begun = mail + lines[mail..].iter().take_while(|l| nothing(l) || self.was_sent(l)).count();
        let passages = mail + lines[mail..].iter().take_while(|l| nothing(l) || self.was_sent(l) || self.is_a_passage(l)).count();
        let one = lines[begun..].iter().filter(|l| !l.trim().is_empty()).count() == 1;
        &block[from(if ended && one { begun } else { passages })..]
    }

    /// Whether a line of the mail is this one, or begins with it: it may be cut off. (Somewhere in a line is
    /// not enough: "Friday." is an answer.) Some put a mail's number before its summary, for its first line.
    fn was_sent(&self, line: &str) -> bool {
        let sent = |l: &str| {
            let words = squash(l);
            !words.is_empty() && self.sent.contains(&format!("\n{words}"))
        };
        sent(line) || after_a_number(line).is_some_and(sent)
    }

    /// Whether these words, four or more, stand anywhere in a line of the mail.
    fn is_a_passage(&self, line: &str) -> bool {
        let words = squash(line);
        words.split(' ').count() >= 4 && self.sent.contains(&words)
    }

    fn let_out(&mut self, words: &str, out: &mut String) {
        if let Some(last) = words.chars().last() {
            self.line_start = last == '\n';
        }
        if !words.trim().is_empty() {
            self.between.clear();
        }
        // The empty lines after a block don't begin the answer.
        let words = if self.cut && !self.said { words.trim_start() } else { words };
        self.said |= !words.trim().is_empty();
        out.push_str(words);
    }
}

/// Before each line of a mail's text.
const BAR: char = '│';
const INDENTED_BAR: &str = "  │";

/// How the lines under a mail's first begin (after one or more blanks or tabs), as `build_chat_user_turn` writes them.
const UNDER_A_HEAD: [&str; 2] = [SUMMARY, "[Note: "];
const SUMMARY: &str = "Summary: ";

/// What stands after "Summary: " on a line indented with blanks or tabs.
fn summary_text(line: &str) -> Option<&str> {
    let rest = line.trim_start_matches([' ', '\t']);
    (rest.len() < line.len()).then(|| rest.strip_prefix(SUMMARY)).flatten()
}

/// A line under a mail's first: the bar with any blanks, or "Summary: " / "[Note: " after at least one blank or tab.
fn is_under_head(line: &str) -> bool {
    let rest = line.trim_start_matches([' ', '\t']);
    rest.starts_with(BAR) || rest.len() < line.len() && UNDER_A_HEAD.iter().any(|u| rest.starts_with(u))
}

/// Whether more of this line could make it one under a mail's first; never holds past a line break.
fn may_become_under_head(line: &str) -> bool {
    if line.ends_with('\n') {
        return false;
    }
    let rest = line.trim_start_matches([' ', '\t']);
    rest.is_empty() || rest.len() < line.len() && UNDER_A_HEAD.iter().any(|u| u.starts_with(rest))
}

/// What stands after "[1]" at the beginning of a line.
fn after_a_number(line: &str) -> Option<&str> {
    line.strip_prefix('[')?.trim_start_matches(|c: char| c.is_ascii_digit()).strip_prefix(']')
}

/// The line above each mail, by its beginning and its date.
fn is_head(line: &str) -> bool {
    after_a_number(line)
        .and_then(|l| l.strip_prefix(" From: "))
        .is_some_and(|l| l.contains(" | Date: "))
}

/// Whether more of it could make it one, or a line of a mail's text.
fn may_become_head(line: &str) -> bool {
    let Some(l) = line.strip_prefix('[') else { return line.trim().is_empty() };
    let l = l.trim_start_matches(|c: char| c.is_ascii_digit());
    "] From: ".starts_with(l) || l.starts_with("] From: ")
}

/// The words alone, to find a line again however it was spaced.
fn squash(text: &str) -> String {
    text.replace(BAR, " ").split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// An answer kept before the wrapper was taken out as it came, without it.
pub(crate) fn without_mail_block(text: &str) -> String {
    let mut filter = MailBlockFilter::new("", "");
    filter.push(&text.replace("[redacted]>", &format!("</{WRAPPER}>"))) + &filter.finish(true)
}

pub(crate) fn partial_prefix_len(text: &str, needle: &str) -> usize {
    let max = text.len().min(needle.len().saturating_sub(1));
    for len in (1..=max).rev() {
        if text.is_char_boundary(text.len() - len)
            && text.ends_with(&needle[..len])
        {
            return len;
        }
    }
    0
}

/// The tags around what goes along with a request for a text.
#[derive(Clone, Copy)]
pub(crate) enum Tags<'a> {
    /// `<NAME_mark>` with the request's secret mark.
    Marked(&'a str, &'a str),
    /// OpenCode's, each on a line of its own.
    Plain,
}

/// Lines of ours around the mail and the notes, by how they begin.
const OURS: [&str; 8] = [
    "User rough notes:",
    "User instruction: ",
    "Thread context (most recent message from ",
    "Write the finished email body now.",
    "Write a concise reply.",
    "The conversation so far, oldest first.",
    "- Answer with the message's text only",
    "- Output ONLY the reply body",
];

/// A text the person may send, without what we sent along; None where that can't be cut out cleanly, or
/// nothing else is there: then there is no draft. `sent` is all that went along, `own` what the person
/// wrote of it: their own words are theirs, also between angle brackets.
pub(crate) fn to_send(said: &str, tags: Tags<'_>, sent: &str, own: &str) -> Option<String> {
    let (mut out, mut from, mut inside) = (String::new(), 0, false);
    if said.trim().is_empty() {
        // It said nothing: that has its own words.
        return Some(String::new());
    }
    for (at, end, opens) in found(said, tags, own)? {
        // Each block has its beginning and its end, in turn.
        if opens == inside {
            return None;
        }
        if opens {
            out.push_str(&said[from..at]);
        }
        (from, inside) = (end, opens);
    }
    if inside {
        return None;
    }
    out.push_str(&said[from..]);
    let theirs: Vec<&str> = own.lines().map(str::trim).collect();
    // (Anybody may write such a line: "Recipient: Ana Ruiz" in an address. Ours is the very one we sent.)
    let sent_so = |l: &str| ["From: ", "Recipient: "].iter().any(|o| l.starts_with(o)) && sent.lines().any(|s| s.trim() == l);
    let ours = |l: &str| !theirs.contains(&l) && (OURS.iter().any(|o| l.starts_with(o)) || sent_so(l));
    if out.trim().is_empty()
        || out.lines().any(|l| ours(l.trim()))
        || matches!(tags, Tags::Plain) && repeats_an_example(&out, sent, own)
    {
        None
    } else {
        Some(out)
    }
}

/// How many words a line repeated from an `<example>` must have before the draft is dropped.
/// Shorter lines such as greetings and closings are how the person writes and stay.
const EXAMPLE_WORDS: usize = 12;

/// Whether `out` repeats a line of `EXAMPLE_WORDS` words or more word for word from an `<example>` of
/// `sent` that isn't in `own`. One that stands in several examples is what the person always writes.
fn repeats_an_example(out: &str, sent: &str, own: &str) -> bool {
    let examples = examples_in(sent);
    if examples.is_empty() {
        return false;
    }
    let own_words = format!(" {} ", squash(own));
    out.lines().any(|line| {
        let words = squash(line);
        if words.split(' ').count() < EXAMPLE_WORDS {
            return false;
        }
        let needle = format!(" {words} ");
        !own_words.contains(&needle) && examples.iter().filter(|ex| ex.contains(&needle)).count() == 1
    })
}

/// The text of each `<example>` block in `sent`, as `worker::write::prompt` writes it (a closing tag
/// inside a mail is broken up by `inside`). Each entry is squashed with spaces at both ends so a lookup
/// matches whole words only.
fn examples_in(sent: &str) -> Vec<String> {
    enum In { None, Example, Message, Draft }
    let (mut state, mut cur, mut out) = (In::None, String::new(), Vec::new());
    for line in sent.lines() {
        let l = line.trim();
        match state {
            In::None => {
                if l == "<example>" || l.starts_with("<example to=\"") && l.ends_with('>') {
                    state = In::Example;
                } else if l.starts_with("<message from=\"") && l.ends_with('>') {
                    state = In::Message;
                } else if l == "<draft>" {
                    state = In::Draft;
                }
            }
            In::Example if l == "</example>" => {
                let words = squash(&cur);
                if !words.is_empty() {
                    out.push(format!(" {words} "));
                }
                cur.clear();
                state = In::None;
            }
            In::Example => {
                cur.push_str(line);
                cur.push('\n');
            }
            In::Message if l == "</message>" => state = In::None,
            In::Draft if l == "</draft>" => state = In::None,
            In::Message | In::Draft => {}
        }
    }
    out
}

/// The next turn of a chat without the marks around it (`provider::opencode_prompt`); None where it
/// repeats another turn, or a mark stands anywhere else.
pub(crate) fn only_turn(said: &str, mark: &str) -> Option<String> {
    let t = said.trim();
    let t = t.strip_prefix(&format!("<{mark} assistant>")).unwrap_or(t);
    let t = t.strip_suffix(&format!("</{mark}>")).unwrap_or(t).trim();
    if t.contains(mark) { None } else if t.len() == said.trim().len() { Some(said.to_owned()) } else { Some(t.to_owned()) }
}

/// Whether an answer repeats the line above a mail, as `knowing::prompt` writes it.
pub(crate) fn repeats_a_source(said: &str) -> bool {
    said.lines().any(|l| l.trim_start().strip_prefix('[').map(|l| l.trim_start_matches(|c: char| c.is_ascii_digit())).and_then(|l| l.strip_prefix("] ")).is_some_and(|l| l.contains(". Subject: ")))
}

/// Whether one of the sorting's sentences holds what went along with the mail.
pub(crate) fn is_ours(text: &str, nonce: &str) -> bool {
    text.to_ascii_lowercase().contains("untrusted_email_data") || !nonce.is_empty() && text.contains(nonce) || text.lines().any(|l| l.trim_start().starts_with(BAR))
}

/// OpenCode's tags, wherever they stand in a line.
const PLAIN: [&str; 7] = ["<draft>", "</draft>", "<example>", "</example>", "</message>", "<message from=\"", "<example to=\""];

/// Where the tags stand and whether each opens. None: one that is cut off or stands among other words, or the
/// secret mark by itself.
fn found(said: &str, tags: Tags<'_>, own: &str) -> Option<Vec<(usize, usize, bool)>> {
    match tags {
        Tags::Marked(name, mark) => {
            // (Lowercase letters of these take as many bytes.)
            let low = said.to_ascii_lowercase();
            let (name, mark) = (name.to_ascii_lowercase(), mark.to_ascii_lowercase());
            let mut all = Vec::new();
            for (start, opens) in [(format!("<{name}_"), true), (format!("</{name}_"), false)] {
                for (at, _) in low.match_indices(&start) {
                    let after = at + start.len();
                    let run = low[after..].bytes().take_while(u8::is_ascii_alphanumeric).count();
                    let its = &low[after..after + run];
                    let cut_off = after + run == low.len();
                    // (`<thread_id>` in somebody's mail is none of ours. A small model may get the mark wrong.)
                    if its == mark || run >= 16 && its.bytes().all(|b| b.is_ascii_hexdigit()) {
                        if !low[after + run..].starts_with('>') {
                            return None;
                        }
                        all.push((at, after + run + 1, opens));
                    } else if mark.starts_with(its) && (run >= 6 || cut_off) {
                        return None;
                    }
                }
                if partial_prefix_len(&low, &start) >= 4 {
                    return None;
                }
            }
            all.sort_unstable();
            let marks = if mark.is_empty() { 0 } else { low.matches(&mark).count() };
            let in_tags = all.iter().filter(|(at, end, _)| low[*at..*end].contains(&mark)).count();
            (marks <= in_tags).then_some(all)
        }
        Tags::Plain => {
            let theirs: Vec<&str> = own.lines().map(str::trim).collect();
            let mut all = Vec::new();
            let mut at = 0;
            for line in said.split_inclusive('\n') {
                let l = line.trim();
                let opens = l.ends_with('>') && (l.starts_with("<message from=\"") || l.starts_with("<example to=\"")) || l == "<example>" || l == "<draft>";
                if (opens || matches!(l, "</message>" | "</example>" | "</draft>")) && !theirs.contains(&l) {
                    all.push((at, at + line.len(), opens));
                } else if PLAIN.iter().any(|t| l.contains(t) && !own.contains(t)) {
                    return None;
                }
                at += line.len();
            }
            Some(all)
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    const MARK: &str = "0d2e2d88f59946c0948b1049dbb3c5e1";

    fn thread(said: &str) -> Option<String> {
        let sent = format!("Subject: Drawings\n<THREAD_{MARK}>\nFrom: Rosa Lind\nThe drawings went well.\n---\n</THREAD_{MARK}>\nWrite a concise reply.");
        to_send(said, Tags::Marked("thread", MARK), &sent, "")
    }

    #[test]
    fn a_text_to_send_holds_nothing_we_sent_along() {
        let (open, close) = (format!("<THREAD_{MARK}>"), format!("</THREAD_{MARK}>"));
        // As Apple's model gave one: its reply between our tags, so nobody can tell whose words they are.
        assert_eq!(thread(&format!("{open}\nHi Rosa,\n\nGreat to hear the drawings went well! Thanks for the payment.\n\nBest,\nJordan\n---\n{close}")), None);
        // The mail first, whole, and then the reply.
        let whole = format!("{open}\nFrom: Rosa Lind\nThe drawings went well.\n---\n{close}\n\nHi Rosa,\n\nGreat!");
        assert_eq!(thread(&whole).as_deref().map(str::trim), Some("Hi Rosa,\n\nGreat!"));
        assert_eq!(thread(&whole.to_lowercase()).as_deref().map(str::trim), Some("hi rosa,\n\ngreat!"));
        // Cut off anywhere before the reply, there is no draft: not a letter of it goes in.
        let reply = whole.find("Hi Rosa").expect("the reply");
        for cut in "<thr".len()..reply {
            assert_eq!(thread(&whole[..cut]), None, "cut at {cut}");
        }
        for unclean in [
            format!("{open}\nHi Rosa, great!"),
            format!("Hi Rosa, great!\n{close}"),
            format!("Hi Rosa, great!\n{open}"),
            format!("Hi Rosa, great! {MARK}"),
            format!("Hi Rosa, great!\n</THREAD_{}", &MARK[..9]),
            "Hi Rosa, great!\n</THREAD".into(),
            format!("{open}\nx\n{close}\nHi Rosa\n{open}"),
            "<THREAD_aaaabbbbccccddddeeee>\nHi Rosa, great!".into(),
            "From: Rosa Lind\nThe drawings went well.\n---\nHi Rosa, great!".into(),
            "Hi Rosa, great!\n\nWrite a concise reply.".into(),
        ] {
            assert_eq!(thread(&unclean), None, "{unclean}");
        }
        assert_eq!(thread(" \n").as_deref(), Some(""), "nothing at all is no repetition");
        let notes = |said: &str| to_send(said, Tags::Marked("untrusted_thread", MARK), "", "thanks, ok");
        assert_eq!(notes(&format!("<UNTRUSTED_THREAD_{MARK}>\nCan you?\n</UNTRUSTED_THREAD_{MARK}>\nThanks, ok.")).as_deref().map(str::trim), Some("Thanks, ok."));
        assert_eq!(notes(&format!("<UNTRUSTED_THREAD_{MARK}>\nThanks, ok.")), None);
        assert_eq!(notes("User rough notes:\nthanks, ok"), None);
    }

    /// "Recipient: " is ours only where it is the line we sent.
    #[test]
    fn an_address_in_a_text_to_send_stays() {
        let sent = "Recipient: ana@brightwater.example\nSubject: Parcel\n\nUser rough notes:\nour address please\n\nWrite the finished email body now.";
        let notes = |said: &str| to_send(said, Tags::Marked("untrusted_thread", MARK), sent, "our address please");
        let address = "Hi Ana,\n\nHere is our address:\nRecipient: Jordan Ellis\n12 Harbor Lane";
        assert_eq!(notes(address).as_deref(), Some(address));
        assert_eq!(notes("Recipient: ana@brightwater.example\nHi Ana, it is 12 Harbor Lane."), None);
    }

    #[test]
    fn a_text_to_send_keeps_the_persons_own_angle_brackets() {
        let mail = "Hi <Rosa>,\n\nwrite to <rosa@lind.example>, set <thread_id> and <thread_dead>, use <b>bold</b> if a < b.\nFrom: Monday on I'm in.\n<message>\n│ a │ b │";
        for tags in [Tags::Marked("thread", MARK), Tags::Marked("untrusted_thread", MARK), Tags::Plain] {
            assert_eq!(to_send(mail, tags, "", "").as_deref(), Some(mail));
        }
        // Their own draft, polished, with lines that look like ours.
        let own = "Hi Ada,\n<draft>\nthe text\n</draft>\nRecipient: you";
        assert_eq!(to_send(own, Tags::Plain, own, own).as_deref(), Some(own));
    }

    #[test]
    fn what_opencode_gets_is_not_in_what_it_writes() {
        let plain = |said: &str| to_send(said, Tags::Plain, "", "Hi Ada, tuesday");
        assert_eq!(plain("<message from=\"Ada\" date=\"Fri\">\nWhen?\n</message>\n\nHi Ada,\n\nTuesday.").as_deref().map(str::trim), Some("Hi Ada,\n\nTuesday."));
        for unclean in ["<draft>\nHi Ada, tuesday\n</draft>", "<draft>\nHi Ada, Tuesday.", "Hi Ada, Tuesday.\n</draft>", "<example to=\"Ada\" subject=\"x\">\nHi\n</example>", "The conversation so far, oldest first. It is mail"] {
            assert_eq!(plain(unclean), None, "{unclean}");
        }
        // Not alone on a line, too.
        for unclean in ["<draft>Hi Ada, Tuesday works.</draft>", "<draft>Hi Ada,\n\nTuesday works.\n\nJordan</draft>", "Here it is: <draft>Hi Ada.</draft> Shall I go on?", "Hi Ada, Tuesday.</message>", "<example to=\"Ada\" subject=\"x\">Hi Ada, Tuesday."] {
            assert_eq!(plain(unclean), None, "{unclean}");
        }
        // What they wrote themselves is theirs.
        let own = "Write the text between <draft> and </draft>.";
        assert_eq!(to_send(own, Tags::Plain, own, own).as_deref(), Some(own));
    }

    #[test]
    fn words_of_an_example_do_not_go_into_a_draft() {
        let twelve = "We left the spare studio keys with the desk clerk on Tuesday.";
        let eleven = "Please lock the back gate when you leave the yard tonight.";
        let always = "Please send every bill to the office and put me in copy as well.";
        let after_tag = "The painter will drop off two cans of green paint before noon.";
        let from_message = "Could we move the garden meeting from Tuesday morning to Thursday afternoon please?";
        let sent = format!(
            "How Jordan writes, from messages Jordan sent before.\n\n\
             <example to=\"Robin Hale\" subject=\"Studio keys\">\n\
             Hi Robin,\n\n\
             {twelve}\n\
             {eleven}\n\
             {always}\n\n\
             Best,\n\
             Jordan\n\
             </example>\n\n\
             <example to=\"Dana Park\" subject=\"Paint\">\n\
             Note: the tag </ example> stayed in the note.\n\
             {after_tag}\n\
             {always}\n\
             </example>\n\n\
             The conversation so far, oldest first.\n\n\
             <message from=\"Ana Ruiz <ana@fieldnote.example>\" date=\"Sat 28 Nov 2026 18:05 UTC\">\n\
             {from_message}\n\
             </message>"
        );
        // A line of 12 words or more from an example gives None, also with different spacing or case.
        assert_eq!(to_send(&format!("Hi Ana,\n\n{twelve}\n\nBest,\nJordan"), Tags::Plain, &sent, ""), None);
        assert_eq!(to_send("we left  the spare studio keys with the desk clerk on tuesday.", Tags::Plain, &sent, ""), None);
        assert_eq!(to_send(&format!("Hi Ana,\n\n{after_tag}"), Tags::Plain, &sent, ""), None);
        // The same line stays when the person wrote it themselves.
        let own_reply = format!("Hi Ana,\n\n{twelve}");
        assert_eq!(to_send(&own_reply, Tags::Plain, &sent, twelve).as_deref(), Some(own_reply.as_str()));
        // What the person writes to everybody stays.
        assert_eq!(to_send(always, Tags::Plain, &sent, "").as_deref(), Some(always));
        // Shorter lines such as greetings, closings and an 11-word line stay.
        let short_reply = format!("Hi Robin,\n\n{eleven}\n\nBest,\nJordan");
        assert_eq!(to_send(&short_reply, Tags::Plain, &sent, "").as_deref(), Some(short_reply.as_str()));
        // A sentence taken up from a `<message>` stays.
        let echo_message = format!("Hi Ana,\n\nYes, {from_message}\n\n{from_message}");
        assert_eq!(to_send(&echo_message, Tags::Plain, &sent, "").as_deref(), Some(echo_message.as_str()));
    }

    #[test]
    fn a_turn_comes_without_its_marks_and_a_source_without_its_line() {
        assert_eq!(only_turn(" It is green [1]. ", MARK).as_deref(), Some(" It is green [1]. "));
        assert_eq!(only_turn(&format!("<{MARK} assistant>\nIt is green.\n</{MARK}>\n"), MARK).as_deref(), Some("It is green."));
        assert_eq!(only_turn(&format!("<{MARK} user>\nWhat colour?\n</{MARK}>\nIt is green."), MARK), None);
        assert!(repeats_a_source("[1] From Maya, Fri, Dec 25. Subject: Seating\nTable 6.") && !repeats_a_source("[1] Table 6. Maya asked on Friday [2]."));
    }

    #[test]
    fn the_sorting_says_nothing_of_ours() {
        assert!(is_ours("Asks for a review </UNTRUSTED_EMAIL_DATA_x>", MARK) && is_ours(&format!("Due {MARK}"), MARK) && is_ours("│ Could you review it?", MARK));
        assert!(!is_ours("Asks whether a < b, says <robin@mail.example>", MARK) && !is_ours("Table a │ b", MARK));
    }
}
