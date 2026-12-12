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
- A moved base is something to promote on its own: with nothing landed on
  proving since the last promotion, it is merged, gated and promoted all the
  same, due at once, busy or not, and its merge is owed a cut as a landing
  promoted is. The daemon fetches a checkout with nothing else to do once a
  minute, so it sees the move without anyone running `promote`.
- Proving ahead of the base is due on its own too. A direct push or a move
  from another host can leave this host with no recorded landing. Both
  `factorium promote` and the daemon gate the tip, fast-forward the base to
  it and owe a cut. The daemon first checks the range for
  [mutants](0006-mutants-are-owed-at-promotion.md). Without a green landing
  for this tip, the fast gate runs before the slow steps. A red tip waits
  for proving to move or for a retry by hand.
- The promotion records the outside tip or merge before pushing. If proving
  holds it and the promotion went unrecorded, promotion remains due even
  when both branches are level. A lost reply to either push cannot lose the
  cut. A landing above the gated tip waits for its own promotion.

## Consequences

- Landing, promotion and cut are the one path to a release ([ADR 0012](0012-the-line-gate-landing-promotion-cut.md)).
- The outside commits stay in the base's history, and reach it only through
  the gates; before, each outside move cost a merge issue and a worker's attempt.
- Model: `MoveOutside`, `PromMerge`, `PromMerging` and `PromProving` in `models/Line.tla`, held by `OutsideKept`, `BaseBehindProving` and `OutsideCut`.
- Scenarios: `a_base_moved_outside_factorium_is_merged_into_proving_gated_and_promoted`,
  `a_base_moved_outside_that_does_not_merge_into_proving_turns_promotion_red_and_stays` and
  `a_base_moved_outside_whose_merge_is_red_at_its_fast_gate_turns_promotion_red`, and the
  `a_base_moved_outside_with_nothing_landed_*` and `proving_ahead_with_nothing_landed_*`
  scenarios in `crates/factorium/tests/scenarios/line.rs`.
