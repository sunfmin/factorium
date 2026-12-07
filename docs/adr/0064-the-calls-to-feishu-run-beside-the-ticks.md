# 64. The calls to Feishu run beside the ticks

Status: accepted. Changes where [ADR 0046](0046-every-message-to-the-owner-is-sent-once-by-key-and-tried-again.md)'s sends run; its keys, its once and its retries stand

## Context

The tick's step "notices to the owner" ran `lark-cli` itself, one call
after another, each up to 30 s. Over the ticks daemon.log kept from
2026-12-06 09:02 to 2026-12-07 11:51 (1605), the step took 310 ms at the
median, 2.2 s at p90, 7.9 s at p99, and 56.9 s at most; 32 passed 5 s,
some sending nothing new. A slow Feishu held the whole tick: four calls at
their limit are two minutes, which the watch reads as a hung daemon.

## Decision

- The tick only decides what is due: each notice is queued under its key
  (as tells and replies were already), and each card's replacement (an
  ask settled, a digest's records overruled) is queued by its card's key.
  No tick calls `lark-cli` to send.
- One task beside the ticks, the sender, makes the calls: the notices
  queued and not sent, in their keys' order, then the replacements; each
  recorded as it comes back, sent or failing. A follow's later replies
  wait for one that failed. One sender runs at a time; a tick, and the
  loop between ticks that hears the owner's taps, start one when something
  queued is not sent and none runs.
- A sender's failures are tried again by the next, not by the one started
  on the tick that collected them: once a tick, as before.
- The reaction on a message kept for the owner chat is a notice too,
  queued under its message's key (`react:<id>`) and made by the sender.
- The listing of the owner's chat for answers no listener heard runs
  beside the ticks too, one at a time; the pass that collects it handles
  what it found, each once as before. One that failed is listed again by
  the next pass, not the one that read it.
- A call over 5 s is named: a send's in the tick's `notices`, the
  listing's in its `heard` (`slow`, `ms`).
- A restart waits until a tick collected the sender. A daemon that dies
  between a send and its record sends it again under the same
  idempotency key: Feishu answers the same message.

## Consequences

- A Feishu that does not answer holds no tick: the lines move and workers
  start; the notice goes once it answers.
- A notice reaches the owner a tick later at most than it would have.
- An answer listed from the owner's chat is handled a pass later than
  it would have been.
- Scenarios: `a_lark_cli_that_does_not_answer_holds_no_tick_and_its_notice_is_sent_once_it_answers`
  and `a_daemon_that_restarts_between_a_send_and_its_record_sends_no_second_message`
  in `crates/factorium/tests/scenarios/notices.rs`;
  `a_listing_feishu_holds_holds_no_tick_and_the_answer_it_lists_is_handled_once_it_answers`
  in `crates/factorium/tests/scenarios/feishu_answers.rs`;
  `a_message_kept_whose_reaction_feishu_holds_starts_its_turn_and_is_reacted_once_it_answers`
  in `crates/factorium/tests/scenarios/owner_chat.rs`.
