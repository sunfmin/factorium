# 68. One change is one issue, and the filing commands hold the rules

Status: accepted

## Context

How to file was a skill, apart from the commands that file: an agent
without it filed by `--help` alone. It split off whatever could land alone,
on one case of 70 minutes. Followed, it made nine issues in one line, all
changing one page; eight became two.

The owner, 2026-12-08:

- 「我们现在开票分得太细的这个毛病。你觉得应该怎么做？更加完美。」 To the rules below: 「按推荐」
- 「我觉着一贯按照我之前的规则。能写进工具的东西就不写进 skill 了。你觉得这些开票的规则等等是不是应该放到 factorium 里面？ 改同一处代码的两件事应该合成一张，这个我赞成。」

The 1126 issues landed in the 14 days before, by the lines their landing
changed (medians, in minutes):

| lines | issues | start to landed | heavy commands | a landing gate not green |
|---|---|---|---|---|
| 0-50 | 242 | 15 | 10 | 10% |
| 50-150 | 227 | 29 | 20 | 13% |
| 150-400 | 252 | 33 | 21 | 28% |
| 400-800 | 164 | 40 | 27 | 21% |
| 800-1500 | 112 | 47 | 32 | 17% |
| 1500-3000 | 98 | 59 | 34 | 21% |
| 3000- | 31 | 80 | 59 | 19% |

Much of an issue's time is fixed, and more lines do not fail more. It is a
correlation: the issues differ in kind.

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
- Refusing a body with no acceptance: of 1255 issues filed in those days it
  would have refused 37, of which 34 landed.

## Consequences

- 395 of those 1255 would have been asked for a reason.
- To undo: drop the check; `--apart` stays a note.
