# 68. One change is one issue, and the filing commands hold the rules

Status: accepted

## Context

How to file was a skill, apart from the commands that file. It split off
whatever could land alone; followed, it made nine issues in one line, all
changing one page.

The owner, 2026-12-08:

- 「我们现在开票分得太细的这个毛病。你觉得应该怎么做？更加完美。」 To the rules below: 「按推荐」
- 「我觉着一贯按照我之前的规则。能写进工具的东西就不写进 skill 了。你觉得这些开票的规则等等是不是应该放到 factorium 里面？ 改同一处代码的两件事应该合成一张，这个我赞成。」

Landed in the 14 days before the rule (1126) and the 14 since its release
(1534, to 2026-12-22), by the lines the landing changed; medians, in
minutes, before / since:

| lines | issues | start to landed | heavy commands | a landing gate not green |
|---|---|---|---|---|
| 0-50 | 242 / 313 | 15 / 24 | 10 / 19 | 10% / 12% |
| 50-150 | 227 / 603 | 29 / 37 | 20 / 26 | 13% / 19% |
| 150-400 | 252 / 336 | 33 / 37 | 21 / 28 | 28% / 30% |
| 400-800 | 164 / 127 | 40 / 54 | 27 / 41 | 21% / 34% |
| 800-1500 | 112 / 80 | 47 / 48 | 32 / 36 | 17% / 28% |
| 1500-3000 | 98 / 39 | 59 / 38 | 34 / 17 | 21% / 18% |
| 3000- | 31 / 36 | 80 / 48 | 59 / 25 | 19% / 11% |

Much of an issue's time is fixed, and more lines do not fail more: since,
21% red both under and over 800. A correlation: the kinds differ.

Measured on a copy of the store: `rows:tracker:issues` closed `landed as`,
without the fits' tasks, bumps, mutants and lightbox reviews; times from
`workers` and `heavy_runs` (asked to ended, overlaps once); lines from
`git diff --numstat <landing>^1 <landing>`, without locks, JSON, SVG,
fixtures and snapshots.

## Decision

- The rules of filing live in `factorium issue add --help`, one change one
  issue first among them. What the tool can do (the `Based on` line) or
  check, it does.
- `issue add`, `worker file` and `issue block` refuse `not_apart` an issue
  that waits for one of its checkout no worker has started, unless
  `--apart` gives one of the help's reasons, kept as a comment.
- What factorium files itself, and a wait under way, elsewhere or for a
  cut, is not asked.

Considered, and not taken:

- The rule only as text, or a warning: text is what was followed too far.
- Refusing a body with no acceptance: of 1255 issues it would have refused
  37, of which 34 landed.

## Consequences

- Measured since, the rule stays, with no limit of size. Issues grew no
  larger: the median went from 212 lines to 110.
- 14 filings seen refused (in transcripts): 11 gave a reason, 2 dropped the
  wait, 1 went into the other; 63 gave one unasked. Before, 395 of 1255
  would have been asked.
- At least 12 issues handed in some parts and filed the rest.
- Idle work's one issue a checkout ([ADR 0014](0014-idle-work.md)): 292
  landed, median 31 minutes, about 3400 of 3970 tasks, 5 minutes each.
- To undo: drop the check; `--apart` stays a note.
