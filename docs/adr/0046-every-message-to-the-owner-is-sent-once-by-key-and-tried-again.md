# 46. Every message to the owner is sent once by key, and tried again

Status: accepted

## Context

ADRs 0040 and 0043 keep each card and each follow's reply in the database
by key, sent once, tried again each tick, a finding past `notice_bound`.
That rule was written three times, once per kind.

Two kinds skipped it: the owner chat's answer
([ADR 0042](0042-the-owner-s-unquoted-messages-are-answered-by-a-session-in-his-control-center.md))
was replied once and, refused, lost, its turn marked failed; the bot's
acknowledgement of an answer and a tap's answer
([ADR 0041](0041-the-owner-s-answers-on-feishu-are-heard-by-listeners-the-daemon-keeps.md))
were not kept at all. Each new kind grew the record by a map and a key
prefix that its readers matched by hand.

## Decision

- One module sends everything factorium sends the owner: a card (an ask,
  a human item, a digest's part, a tell), a card's replacement, a reply in
  a message's thread (a follow's, the owner chat's answer, an
  acknowledgement), and a tap's answer. A caller gives it the notice and a
  typed key; the key's text, which names it once and is its idempotency
  key, is the module's alone.
- What is sent is kept with the notice itself, so which notice a message
  is needs no key read by its caller.
- A notice whose text nothing reads again (a tell, a reply, a tap's
  answer) is queued in the database first, then sent: one refused is
  tried again each pass, as a card is, and past `notice_bound` is a
  finding, `notice:<its key>`.
- A turn of the owner chat that ended is recorded as it went; a reply
  Feishu refuses is a notice failing, not the turn's failure.
- Events kept before this read as they were (ADR 0025): a sent record
  without its notice is known by its key.

## Consequences

- A new kind of message is a new key and notice, not a new map.
- The owner gets the owner chat's answer once Feishu takes it, at most a
  tick late, not never.
- Scenarios: `fails_then_found` in
  `crates/factorium/tests/scenarios/notices.rs`, used for each kind.
