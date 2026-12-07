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
- A call over 5 s is named in the tick's `notices` (`slow`, `ms`).
- A restart waits until a tick collected the sender. A daemon that dies
  between a send and its record sends it again under the same
  idempotency key: Feishu answers the same message.

## Consequences

- A Feishu that does not answer holds no tick: the lines move and workers
  start; the notice goes once it answers.
- A notice reaches the owner a tick later at most than it would have.
- Still in the tick: the listing of the owner's chat for answers no
  listener heard, and the reaction on a message kept for the owner chat.
- Scenarios: `a_lark_cli_that_does_not_answer_holds_no_tick_and_its_notice_is_sent_once_it_answers`
  and `a_daemon_that_restarts_between_a_send_and_its_record_sends_no_second_message`
  in `crates/factorium/tests/scenarios/notices.rs`.
