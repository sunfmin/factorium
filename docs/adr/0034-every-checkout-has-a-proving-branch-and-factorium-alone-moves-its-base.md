# 34. Every checkout has a proving branch, and factorium alone moves its base

Status: accepted

## Context

A base branch is what every host and every release builds from. Two paths
to it, one through proving and one straight to the base for repos with
nothing slow to gate, would be two sets of rules; and a base that something
else moves is a base no gate has passed.

## Decision

- Every checkout has a proving branch: one path for every repo. A repo with
  no slow steps has one too; its promotion runs no slow steps.
- factorium is the one writer of a managed repo's base: the base is moved
  only by promotion, and only by fast-forward to a tip its gates passed.
- Amended 2026-12-05: a base moved outside factorium (a commit pushed onto it
  by hand, a pull request merged into it) is merged into proving, not
  refused. The owner: "感觉如果分叉了，就合进来，然后再往慢里合，应该是这样的操作"
  (when it forks, merge it in, then on into the slow gate).
- The promotion
  that finds the base not an ancestor of the proving tip merges the base onto
  the tip, one merge commit (never a rebase, never a force), runs the fast
  gate then the slow steps on it, pushes proving to it, then fast-forwards
  the base to it, and records the base commit and the commits it brought in.
  Only a merge that conflicts (outside `[gate] regenerated`, taken from
  proving's copy as a landing's are) or whose gate is red turns promotion
  red, nothing pushed, and stays red until proving moves.
- With no local landing, a moved base or proving ahead of the base is due
  at once, even when busy. This includes direct pushes to proving and a
  checkout moved from another host. The daemon fetches quiet checkouts
  once a minute and checks [mutants](0006-mutants-are-owed-at-promotion.md)
  before gating. Both the daemon and `factorium promote` run the fast gate
  then the slow steps on a tip without a green landing. A red tip waits for
  proving to move or a retry by hand.
- Either promotion owes a cut. Before pushing, the line records the outside
  tip or merge. If proving holds it but the promotion went unrecorded,
  promotion stays due even with both branches level. A lost reply to either
  push cannot lose the cut. Later landings wait for their own promotion.

## Consequences

- Landing, promotion and cut are the one path to a release ([ADR 0012](0012-the-line-gate-landing-promotion-cut.md)).
- The outside commits stay in the base's history, and reach it only through
  the gates; before, each outside move cost a merge issue and a worker's attempt.
- Model: `MoveOutside`, `PromMerge`, `PromMerging` and `PromProving` in `models/Line.tla`, held by `OutsideKept`, `BaseBehindProving` and `OutsideCut`.
- The `a_base_moved_outside_*` and `proving_ahead_*` scenarios in
  `crates/factorium/tests/scenarios/line.rs` cover both branches.
