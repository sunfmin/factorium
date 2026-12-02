# 41. The owner's answers on Feishu are heard by listeners the daemon keeps

Status: accepted

## Context

ADR 0040's cards carry acts, and nothing read the owner's taps. Measured
2026-12-02: `lark-cli event consume card.action.trigger --as bot` (a
websocket, no public URL) printed one NDJSON line a tap, its `token`
updating the card at most twice within 30 minutes; answered through it at
once (1.4 s from the line), the tapped card stayed settled, where a card
replaced only by PATCH came back old in the owner's client and he tapped
its old button. A client still sends a replaced card's buttons: a close
came 5 s after the refile that replaced its card.

A reply the owner quoted on a card arrived on `im.message.receive_v1`
naming that card. One sent while no listener ran (stopped 09:34:24, sent
09:34:33, the next ready by 09:35:00) never arrived; the chat's listing
had it. A tap while none runs fails in the owner's client.

## Decision

- While `feishu_owner` is set, the daemon keeps one listener per event,
  `lark-cli event consume <event> --as bot`, as its child, its stdin held
  open (its end is the listener's signal to exit). Each tick starts one
  that exited; one not ready (`[event] ready` on stderr) for
  `listen_bound` is a finding. Between ticks their lines are handled at
  once.
- Each tap and message is handled once, its event's or message's id kept
  in the database (ADR 0025). Only the owner's are; a tap's act is one of
  the seven the cards carry, else refused.
- An act is applied as the owner's command (`issue ready|close|comment`,
  `decided --overrule`, or the closed issue filed again) against the
  issue's or record's standing now, not the card's; taps in the order
  Feishu stamped them. One no longer valid is refused.
- A tap is answered at once through its token, the card as it stands now
  with what was done or why not; the replacement of ADR 0040 follows.
- A message is text, never a command: quoting an ask's card, a comment
  (and a ready while it waits); a one-record digest card, an overrule.
  Anything else gets a bot reply saying how.
- Feishu does not redeliver: as the message listener becomes ready, and
  every 5 minutes, the owner's chat is listed since the last handled.
- A closed issue takes no comment: the issue filed again names it.

## Consequences

- The owner answers from his phone; doctor's asks and `decided` are for
  what he did not answer there.
- A tap lost while no listener ran stays unsettled in his client: his sign
  to tap again.
