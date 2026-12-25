# Every rule change tried, in order

Scored on the tuning mail as it stood at 11:55 PM on 23 December 2026: 1,188 made-up emails, of
which 1,093 are in the natural mix with 40 asks, plus 95 extra asks. "Right" is the share of
picks that were right, on the natural mix only.

- **Today's rules, through the real engine:** right 22/140 = 16%, found 22/40 natural and 76/135
  = 56% of all asks.
- **The new reader (`src/ai/asks.rs`)** is scored outside the engine, on what the engine knew
  about each email. It isn't connected to the app yet, so these are not app results.

Try 10's phrases were written after reading the subjects of the asks it had missed, so its gain is
partly memorised. The batches added later (unclear, home and travel, social, mixed) are scored once
before anyone looks at their mistakes, as a fairer check.

```text
23:55 | reader as first written, not tuned | right 26/39 = 67%  found 26/40 natural, 66/135 = 49% of all asks
23:56 | 1 'please sign in' is not a signature | right 25/35 = 71%  found 25/40 natural, 63/135 = 47% of all asks
23:56 | 2 sentences put to someone else by name don't count | right 25/33 = 76%  found 25/40 natural, 63/135 = 47% of all asks
23:56 | 3 a person's question sent to you directly: 1 -> 3 points | right 26/39 = 67%  found 26/40 natural, 67/135 = 50% of all asks
23:56 | 3b the same, only from someone Jordan has written to | right 26/35 = 74%  found 26/40 natural, 67/135 = 50% of all asks
23:56 | 4 'person' needs a name that matches the address, or a known sender | right 26/33 = 79%  found 26/40 natural, 67/135 = 50% of all asks
23:56 | 5 no bulk penalty when the ask has a deadline, a cost or is still open | right 27/34 = 79%  found 27/40 natural, 74/135 = 55% of all asks
23:56 | 6 more ways to say a bill is owed, none when it says paid | right 27/34 = 79%  found 27/40 natural, 74/135 = 55% of all asks
23:57 | 6 reverted (no gain) | right 27/34 = 79%  found 27/40 natural, 74/135 = 55% of all asks
23:58 | 7 Feedback-ID alone is not bulk | right 28/37 = 76%  found 28/40 natural, 77/135 = 57% of all asks
23:58 | 8 +2 when the subject itself carries the ask | right 29/40 = 72%  found 29/40 natural, 78/135 = 58% of all asks
23:58 | 9 (with 7, without 8) a mail with a sign-in code is no ask; 'locked' must be about an account | right 28/35 = 80%  found 28/40 natural, 77/135 = 57% of all asks
23:58 | 10 say more ways an account can be tampered with or on hold | right 31/40 = 78%  found 31/40 natural, 86/135 = 64% of all asks
```

## Fresh check after try 10

Scored once, before anyone read the mistakes, on batches no rule had been tuned on (tuning side only,
emails where both readers gave the same needs-you label):

| Mail | Today's rules | New reader |
| --- | --- | --- |
| Unclear (84 emails, 28 asks) | right 11/18, found 11/28 | right 10/12, found 10/28 |
| Other languages (90 emails, 4 asks) | right 1/2, found 1/4 | right 0/0, found 0/4 |

So the reader raises far fewer false alarms on new mail too, but its better reach on the tuning mail
did not carry over. From here on these batches are tuning mail like the rest.

## Tries 11 to 16, on the larger tuning set

1,366 emails, 1,183 of them in the natural mix with 44 asks. Today's rules on this set: right 23/142 =
16%, found 23/44 natural and 77/139 = 55% of all asks.

```text
00:25 | 11 no change: the same reader on the larger tuning set (1,366 emails) | right 31/40 = 78%  found 31/44 natural, 86/139 = 62% of all asks
00:26 | 12 a request counts by its shape, not only by listed phrases | right 31/44 = 70%  found 31/44 natural, 87/139 = 63% of all asks
00:26 | 13 a request with a date or a consequence is an ask even when its kind is unknown | right 31/44 = 70%  found 31/44 natural, 87/139 = 63% of all asks
00:26 | 14 a deadline is worth 2 next to a request | right 31/45 = 69%  found 31/44 natural, 89/139 = 64% of all asks
00:26 | 15 (without 12-14) read more ways to set a deadline | right 32/41 = 78%  found 32/44 natural, 90/139 = 65% of all asks
00:26 | 16 a deadline is worth 2, not 1 | right 33/43 = 77%  found 33/44 natural, 93/139 = 67% of all asks
```

Tries 12 to 14 were taken out: recognising a request by its grammar added false alarms and found almost
nothing new. Tries 15 and 16 were kept. The home and travel, social and mixed batches are the next
fresh check and have not been looked at.

## Tries 17 and 18: other languages

```text
00:31 | 17 the same ideas in nine more languages, phrases written without reading the misses | right 33/43 = 77%  found 33/44 natural, 95/139 = 68% of all asks
00:31 | 18 questions in other languages; two ad words that matched too much taken out | right 35/46 = 76%  found 35/44 natural, 99/139 = 71% of all asks
```

Both kept. The phrases of try 17 were written without reading the emails it missed; try 18 came from
reading them.

## Second fresh check, after try 18

Scored once, before anyone read the mail or the mistakes: home and travel, social, and a mixed
fortnight (tuning side, 263 emails of realistic length, 6 asks, both readers agreeing on all).

| | Picks that were right | Asks found | False alarms |
| --- | --- | --- | --- |
| Today's rules | 5 of 23 | 5 of 6 | 18 |
| New reader | 4 of 7 | 4 of 6 | 3 |

The drop in false alarms holds on new mail. Six asks are too few to say how many it finds.

## Placement: where the rest goes

On the full tuning set (1,446 in the natural mix) today's rules put 708 = 49% in the right place. Two
rules were sketched in a script on the engine's own view of the mail. Neither is in the app.

| Rule | Right place | What it costs |
| --- | --- | --- |
| A. Promotions filed as newsletters go to Everything Else | 786 = 54% | 6 of 125 newsletters go with them; nothing leaves Home |
| B. Tool notices about other people's work leave Updates | 772 = 53% | 15 updates or asks leave Home, one of them a real ask |

A is worth building. B is rejected as sketched: it hides mail that matters.

## First score inside the engine

Commit b5c9152, the reader as of try 10, on the 1,188 emails of the first baseline: right 31/40 = 77.5%, found
31/40 natural and 86/135 = 64% of all asks. Exactly what the reader scored by itself, so the scores
taken outside the engine can be trusted. No ask or update left Home for Everything Else. Right place: 56%, was 47%.

On the full tuning set (1,629 emails, 50 asks in the natural mix), outside the engine: today's rules
right 28/165 = 17%, found 28/50 and 82/145 = 57% of all asks. Reader after try 18: right 39/53 = 74%,
found 39/50 and 103/145 = 71%. Try 19 leaves out quoted earlier messages: no change in score, kept because real
replies quote and these emails rarely do.

## When only the preview is there

The app first sorts mail from its preview. The same reader (after try 19) on the full tuning set, outside the
engine, given the first 48 words of each email, at most 220 characters, and no amounts or dates:

| | Right | All asks found |
| --- | --- | --- |
| Full text | 39/53 = 74% | 103/145 = 71% |
| Preview only | 23/32 = 72% | 45/145 = 31% |

All other scores here assume the full text. They hold in the app only if mail is sorted again once its text has
arrived (fcc3d1b on night/needs-you-split).

## A review by a fresh reader, and what it changed (tries 20 to 23)

A fresh agent read the code without seeing the scores and found 15 faults this mail set had not shown. Among them:
"Hey, can you ..." was thrown away because "Hey" passed for a name; "If you have a moment, could you ..."
counted as a condition; "points" matched in "endpoints" and "resolved" in "unresolved"; and "by 5pm Dec
18" gave the 5th. About a dozen of the examples were rerun by hand and all were real. Phrases now match
whole words only, and 47 plain cases, most of them the review's, are tests in `asks.rs`.

```text
01:23 | 20 whole words only; every fault the review found | right 36/48 = 75%  found 36/50 natural, 97/145 = 67% of all asks
01:24 | 21 fast matching, plain invoices, 39 plain cases as tests | right 36/49 = 73%  found 36/50 natural, 97/145 = 67% of all asks
01:25 | 22 fewer broad words, the engine's strict code check | right 36/49 = 73%  found 36/50 natural, 97/145 = 67% of all asks
01:25 | 22 fewer broad words, the engine's strict code check | right 40/52 = 77%  found 40/50 natural, 103/145 = 71% of all asks
01:26 | 23 the engine's strict code check, 47 plain cases | right 40/52 = 77%  found 40/50 natural, 103/145 = 71% of all asks
```

The score barely moved, which says more about the mail set than about the faults: made-up mail didn't
contain the most ordinary sentences.

## Second score inside the engine

Commit 9d558a3, on the full tuning set: right 40/51 = 78.4%, found 40/50 natural and 103/145 = 71% of all asks. Today's
rules on the same mail: 28/165 = 17%, 28/50 and 82/145 = 57%. Unclear mail by itself: right 12/15, found 12/31. Right place: 848/1446 = 59%,
was 49%. Newsletters still right: 125 of 142, as before. One update and three others left Home for Everything
Else.

The promotions rule, made stricter after the review, moves far fewer offers than the sketch did, and loses no newsletter.

## Third fresh check: 300 short everyday emails

Written by an agent that had not seen the rules, because the review showed this mail set lacked ordinary sentences. Labelled by
its writer only. Scored once through the engine (9d558a3), before anyone read them.

| | Right | Found |
| --- | --- | --- |
| All | 75/79 = 95% | 75/140 = 54% |
| Typed by people Jordan knows | 37/40 | 37/65 |
| Typed by people writing for the first time | 9/10 | 9/15 |
| Automatic mail | 21/21 | 21/40 |
| Other languages | 8/8 | 8/20 |

Half of these emails need the person, far more than in a real mailbox, so the 95% can't be compared with the other scores.
Today's rules are not scored on them yet.

## Tries 24 to 26: ordinary questions and instructions

Made after reading the misses on the everyday mail, which is tuning mail from here on (`everyday.jsonl`).

```text
01:29 | 24 two demo mails as cases, more ways to ask for a sign-off | right 40/52 = 77%  found 40/50 natural, 103/145 = 71% of all asks
02:02 | 25 questions without 'you', instructions with a limit, being called on by name | right 43/66 = 65%  found 43/50 natural, 111/145 = 77% of all asks
02:02 | 26 an instruction needs its limit in the same or the next sentence | right 43/56 = 77%  found 43/50 natural, 111/145 = 77% of all asks
```

On the everyday mail, outside the engine: after try 25 right 114/120, found 114/140 = 81% (was 54%). Try 26 keeps that and takes
back nearly all the false alarms of try 25.

## A second review (try 27)

Another fresh agent ran every example of the first review and 220 ordinary emails of its own, with the answers decided before
running: 202 right, 17 asks missed, 1 false alarm. It traced the faults to 12 causes, among them: "120,00 EUR" was read as zero because it
ends in "0,00 EUR", "Google Calendar" passed for a person, and "all you need to know before Monday" for an instruction. Most are
fixed, with 22 more plain cases as tests.

```text
02:32 | 27 the second review's causes | right 43/56 = 77%  found 43/50 natural, 111/145 = 77% of all asks
```

Only 14 of the 1,629 tuning emails got different points and one changed place, so this set can't show such faults. On the everyday mail: right
113/119, found 113/140.

## Try 28: parcels

Today's rules called a parcel arriving today a "delivery issue", because "signature required" was on their list of problems. The
reader left it out already. Of 18 parcel mails in several wordings and four languages it got 15 right, and 18 after this try.

```text
02:59 | 28 parcels: fine ones out, stuck ones in, 18 wordings | right 43/56 = 77%  found 43/50 natural, 112/145 = 77% of all asks
```

## THE FINAL SCORE

Run once, at 3:41 AM on 24 December 2026, both versions through the engine: today's rules (24048b5, the rules of 3642f88)
and the new ones (0ebb0a9c). Totals only; nobody who tunes the rules has read these emails.

| Locked mail | | Today's rules | New rules |
| --- | --- | --- | --- |
| Company-style mail, natural mix (614 emails, 15 asks) | picks that were right | 10/67 = 15% | 8/14 = 57% |
| | asks found | 10/15 | 8/15 |
| | false alarms | 57 | 6 |
| Everyday mail (400 emails, 60 asks) | picks that were right | 36/45 = 80% | 48/53 = 91% |
| | asks found | 36/60 | 48/60 |
| | false alarms | 9 | 5 |
| Both together (1,014 emails, 75 asks) | picks that were right | 46/112 = 41% | 56/67 = 84% |
| | asks found | 46/75 = 61% | 56/75 = 75% |
| | false alarms | 66 | 11 |
| Company-style asks with the extra ones (80) | asks found | 42 = 53% | 46 = 58% |
| Unclear mail (22 asks) | right; found | 10/16; 10 | 7/9; 7 |

On company-style mail the new rules raise far fewer false alarms but found two asks fewer in the natural mix, and three fewer in
unclear mail. The samples are small: 8 of 15 could be anything from 30% to 75%. They did worse here than on
the tuning mail (57% right against 77%), as expected of mail nobody tuned on. By type, approvals got worse (4 of 12,
was 6).

These sets are used up. A later version needs new unseen mail to be judged fairly.

## After the final score: what other testers' mail showed (tries 30 to 37)

A second group wrote 48 mails without seeing this set and scored the app with the rules above: 13 of 34 asks in Needs you,
no false alarms, 3 asks put away outside Home. Those mails are used up too. The kinds they showed are written
again, 91 mails in other words, in `costly.jsonl`: comments and mentions, club and school letters, forwards handed over, silence taken for
an answer, blocked cards, failed payments, things that run out, and as many look-alikes that need nothing.

```text
30-31 approvals named as nouns in a tool's subject             | tuning 44/57 = 77% right, 44/50 found, 114/145 of all asks
32-33 comments, handed-over forwards, losses, things running out | tuning 46/65 = 71% right, 46/50, 116/145
34    the new words bounded: orders, duties, "tell me"         | tuning 46/60 = 77% right, 46/50, 116/145
35-37 holidays as days, nothing due stays nothing due          | tuning 46/60 = 77% right, 46/50, 116/145; everyday 115/122 = 94%, 115/140
38    questions typed without a mark, "or the order will …", unpaid is open, copied but called by name | tuning 47/61 = 77% right, 47/50, 121/145; everyday 129/136 = 95%, 129/140
39    "Completed: please sign", "zero failed sign-ins", "no need to reply unless" are no asks | tuning 47/57 = 82% right, 47/50, 121/145; everyday 129/135 = 96%, 129/140
```

Tries 38 and 39 were made by reading what the tuning mail still missed, so their gain here is worth less on new mail.

On `costly.jsonl` the rules before found 8 of 52 asks with 1 false alarm in 39; these find 49 with 1. One half was kept closed until
try 34 and then scored once: 20 of 24, no false alarms in 18. The same author wrote the mails and the rules, so this
shows that the kinds are covered, not how often they are met. It needs mail from somebody else for that.

## Ways of asking, not kinds of mail (tries 40 to 45)

The testers' second set, 62 mails, was scored blind in the app with the rules of try 37: 8 of 27 asks in Needs you (2 with the rules
of c85765c), 3 false alarms in 35 (5), 1 ask outside Home (2). On `costly.jsonl`, by the author of the rules, the same rules found 49 of 52.
That gap is the measure of tuning on one's own writing. The missed mails shared no words, but ways of asking.

```text
40    long sentences are quoted from the part that asks; people get an "Asks …" reason | meant to change no pick
41    questions asked of the air aren't questions             | tuning 47/56 = 84% right, 47/50, 121/145; testers' second set 8/27, 1 false alarm in 35
42    what somebody lacks, orders without "please", answers wanted, any forward put to "you" | tuning 47/64 = 73%, 47/50, 122/145; second set 15/27, 0
43    pleasantries and newsletters out again                  | tuning 47/60 = 78%, 47/50, 122/145; second set 19/27, 0
44-45 an order behind an "if", "by the 6th", tips are no orders | tuning 47/56 = 84%, 47/50, 122/145; second set 22/27, 0; everyday 130/135 = 96%, 130/140
```

The numbers for the second set after try 40 are from having read it. Only new mail by others can tell whether the shapes hold.
