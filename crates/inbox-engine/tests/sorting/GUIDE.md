# Sorting test set: how it is written and labelled

Made-up mail for measuring the on-device sorting rules. Nothing here comes from a real mailbox.

## The mailbox

Everything arrives at one invented person, Jordan Ellis: `jordan.ellis@postbox.example` (personal)
or `jordan@fieldnote.example` (work, a small software company). Jordan rents a flat, has a bank,
cards, subscriptions, a code host, a few friends and relatives, and takes one evening course.
"Now" is Thursday 17 December 2026, 12:00 Pacific.

Every company, person and domain is invented. Domains end in `.example` (`mail.brand.example` is
fine for a sending subdomain). No real brands, people, addresses, phone numbers or links.

## One email per line (JSONL, UTF-8)

| Field | Meaning |
| --- | --- |
| `id` | `<batch>-001`, unique |
| `kind` | what sort of mail it is, from the batch brief |
| `template` | short slug shared by mails made from the same sender template |
| `lang` | `en`, `es`, `de`, ... |
| `from_name`, `from_addr` | as in From |
| `to`, `cc` | arrays of addresses, as in the headers (a list address when it went to a list) |
| `subject`, `date` | date is ISO 8601 with offset, within the 60 days before "now" |
| `headers` | object of the other raw headers a real mail of this kind has: `List-Id`, `List-Unsubscribe`, `List-Unsubscribe-Post`, `Precedence`, `Auto-Submitted`, `X-Auto-Response-Suppress`, `Feedback-ID`, `Reply-To`, `Authentication-Results`. Leave out what it would not have |
| `text` | the full plain-text body, including footer |
| `html` | optional: the HTML body, for designed mail |
| `attachments` | array of `{name, mime}` |
| `invite` | optional `{title, start, end, location}` for a calendar invitation |
| `written_to` | true when Jordan has emailed this address before |
| `earlier` | earlier messages in the conversation, oldest first: `{from_me, from_name, from_addr, date, text}` |
| `needs_you`, `ask`, `job`, `note` | the labels, below |

## Labels

**`needs_you`** is true only when Jordan personally has to do something, and something is lost,
blocked or left hanging if they never do. Judge it from the whole mail, as Jordan would on reading it.

True: a bill Jordan must pay (not on autopay); a failed payment; a document waiting for their
signature; a review, approval or access request addressed to them; a sign-in or change Jordan did
not make, or that the mail says to check; a form or piece of work they must submit; choosing or
confirming a time; a real person's question or request to them; a delivery that fails without them.

False: anything optional or promotional, whatever words it uses; receipts and autopay notices;
confirmation of something Jordan just did (a sign-in they made, a password they changed); sign-in
codes; notices sent to everybody where nothing is asked of Jordan in particular; policy updates;
other people's activity; reminders about something already done; expired or resolved matters;
invitations to webinars, surveys and sales; scams, which must never be shown as a task.

A bulk mail can be true when it carries a real personal obligation (course registration closes and
Jordan has not registered). That is rare.

**`ask`** when true: `payment`, `approval`, `security`, `submission`, `scheduling`, `personal`,
`delivery`. Otherwise `null`.

**`job`**: `ask` (needs_you true) · `update` (news about something of Jordan's under way) ·
`read` (newsletter, digest, article) · `new_person` (a real individual writing for the first time,
who is not selling in bulk) · `record` (receipt, statement, confirmation to keep) · `waiting`
(Jordan wrote last and is owed an answer) · `other` (promotions, social, everything else).

**`note`**: under 15 words, why.

Settled cases, where two careful readers would differ:

- Sign-in codes, sign-in notices and account changes are `update`. (The demo mailbox files routine
  sign-in notices under Everything Else. Here they stay in sight, because a rule can't always tell
  a sign-in Jordan made from one they didn't.)
- Orders, receipts, statements and card-used alerts are `record`. Shipping, and notice of a charge
  still to come, are `update`.
- Tool notifications (code host, builds, trackers, monitoring, team administration) are `update`
  when they are about Jordan's own work or account, and `other` when they are about someone else's,
  weekly tool reports included.
- Security news and tips are `other`, and so are policy and privacy notices sent to everybody.
  Scams are `other`.
- Mail a person typed that asks nothing of Jordan is `update`, in group threads too: the app never
  hides people.
- An appointment, booking or trip still ahead is `update`, its confirmation included. An invoice
  sent to others with Jordan copied is `record`. A notice to the whole company or building is
  `other`.
- Judge every mail as it was the minute it arrived, not from 17 December: a reminder for an
  appointment that has since passed was still ahead then, so it is `update`.
- Calendar invitations and changes to them are `update`, optional group events included.
- "I'll go ahead unless you object" is not an ask when silence does no harm. A colleague's or
  friend's direct request or question is one, even when they say there is no rush, and so is an
  approval Jordan is named for, even when others could give it.
- A digest or bulletin is `read`, whoever sends it. A single post to a discussion list is `other`. A
  report on Jordan's own usage (storage, energy, build minutes) is `update`.

## The files

- `working.jsonl`: for tuning.
- `everyday.jsonl`: 300 short, plain emails, for tuning since try 24. Labelled by their writer only, and about half
  need Jordan, so use it to find what is missed, not to estimate accuracy on a real mailbox.
- `costly.jsonl`: 91 mails of kinds other testers found missing (mentions, club letters with a deadline, handed-over forwards,
  costly company mail) and their look-alikes. For tuning; written and labelled by one author. Half asks, so no natural mix.
- `testers.jsonl`: 110 mails by other testers, who scored the app with them blind and gave them up afterwards (`u-`: their first 48,
  `s-`: 62 made hard on purpose). For tuning now. Only the sender's kind and whether the reader is needed were labelled; the type of ask is not.
- `everyday-final.jsonl`: locked. 400 short, plain emails, 60 of which need Jordan, labelled twice.
- `final.jsonl`: locked. For one final score. Don't read it and don't choose rules by it.
- `TRIES.md`: every rule change tried, with its score.
