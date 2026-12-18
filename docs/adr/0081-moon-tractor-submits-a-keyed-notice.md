# 81. Moon Tractor submits a keyed notice

Status: accepted

## Context

Moon Tractor knows which changes matter and when the owner asked for
news. Factorium knows which asks and goals already have cards. The
owner chose to “Pass an explicit keyed Moon Tractor notice to the
existing owner queue.”

## Decision

The owner opts in locally. Moon Tractor supplies changes or an
exceptional alert. It owns the schedule and identifies overlap by the
exact card key. Two decisions about the same issue can need different
answers, so issue membership alone would hide new work.

The notice log checks references, reserves the key and keeps the
original submission in one decision. A covered item stays in that
record for retry comparisons. Only uncovered items go to the sender
(ADRs 0046 and 0064). The sender's own record confirms delivery.

## Consequences

A retry can recover the receipt even after midnight. Disabling
submissions leaves accepted work to drain. No tick looks for Moon
Tractor. The change feed carries keys alone and the sender passes
briefing text on stdin. A quoted answer names the briefing in the
owner chat without copying submitted text into a session prompt.
