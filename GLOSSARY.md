# Glossary

## The concepts

factorium has these concepts and no others: adding one needs the owner's
approval and an entry here ([ADR 0007](docs/adr/0007-the-concepts-are-fixed.md)).
Each command's `--help` says how it works; the ADRs say why.

1. **Host**: the one machine and its one user account. One daemon
   (`factorium run`) and one SQLite database hold everything factorium
   knows of it.
2. **Checkout**: a repo on the host's checkout list: its path, base branch,
   proving branch, its default role, if any, and what the repo declares in
   its `factorium.toml`.
3. **Issue**: a piece of work in the host's tracker: title, body, the files
   it names, what blocks it, comments, and whether it is ready, waiting for
   a human, or closed. It may name the role its worker plays and the
   account it starts on ([ADR 0008](docs/adr/0008-roles-and-waiting-issues.md)).
4. **Worker**: one harness session working one issue in its own worktree,
   branched from the proving tip. It ends with `factorium worker done`,
   `factorium worker escalate`, or by failing.
5. **Harness**: a coding agent program factorium starts (Claude Code,
   Codex, pi, DSH, Kimi Code, Grok, Antigravity CLI). The session file is
   the turn.
6. **Kit**: the checkouts pinned to one engine (`kit pin`).
7. **Account**: an engine subscription, kept in stablehand, its one home
   ([ADR 0009](docs/adr/0009-accounts-are-stablehands.md)).
8. **Admission**: whether one more worker may start now, from the host's
   memory and disk alone; no concurrency number, and no heavy command's wait
   or load, which are the heavy queue's
   ([ADR 0058](docs/adr/0058-admission-holds-a-start-only-on-what-it-takes.md)).
9. **Resource** and **heavy command**: a resource is a name and a capacity
   rule, with one queue each: a named resource of `slots = n`, or `host`,
   as many as the host's readings have room for, which is the heavy queue. A heavy
   command asks for one or more (`worker exclusive`, `heavy run`, every
   gate run; none named is `host`)
   ([ADR 0011](docs/adr/0011-resources-queue-shortest-hold-first.md)).
   One with a probe is **down** while it fails: what asks for it waits
   ([ADR 0053](docs/adr/0053-a-resource-that-can-die-declares-its-probe-and-repair.md)).

   A heavy command's **cost** is the cores its last runs took: `host` starts it while the
   CPU read, the cost of those started since and its own stay within bound
   ([ADR 0059](docs/adr/0059-the-heavy-queue-starts-by-learned-cost.md)).
   A command run by hand is **short** when its last 5 runs took under 30 s at
   their 90th percentile: it **bypasses** the line and starts at once
   ([ADR 0061](docs/adr/0061-a-short-command-passes-the-heavy-line.md)).
10. **Hot worker**: a worker whose processes take more than their share of
    CPU, memory, disk written, disk held or process creation, or that
    stalled holding build locks. Its evidence is taken at once; it is a
    finding for the watch.
11. **Gate**: the repo's own fast and slow commands, each with its limit.
12. **Landing**: a worker's `done`: its branch merged onto the proving tip,
    the fast gate run on the merge, and proving moved to it
    ([ADR 0012](docs/adr/0012-the-line-gate-landing-promotion-cut.md)).
    A checkout's landings are a **stack**: each merged onto the one below,
    their gates at once; proving moves to the deepest all-green merge
    ([ADR 0019](docs/adr/0019-stacked-landing-gates.md)).
13. **Promotion**: its gate on the proving tip, then the base branch
    fast-forwarded to it. One at a time per checkout.
14. **Cut**: a version made from the base branch: set, push its own
    branch, gate, tag, publish, install.
15. **Watch**: one resident agent session on the host, to which every
    finding goes
    ([ADR 0013](docs/adr/0013-the-watch-and-the-daemon-it-reads.md)).
16. **Idle work**: what a checkout declares under `[idle]`: steps too slow
    for any gate, run while the host is idle, then its tasks line,
    whose **idle tasks** one issue of the checkout lists
    ([ADR 0014](docs/adr/0014-idle-work.md)).
17. **Urgent**: the owner's mark on an issue, which puts its start, its
    worker's heavy commands and its landing ahead, and, while its worker
    lives, cuts short another worker's or program's heavy command, never a
    start or a line move, when its own waits with no room (the halt)
    ([ADR 0015](docs/adr/0015-an-urgent-issue-halts-the-host.md)).
18. **Goal**: one thing the owner asked for and the issues that make it, of
    any checkouts; done once they can use it
    ([ADR 0069](docs/adr/0069-a-goal-is-kept-in-factorium-and-done-when-installed.md)).

## Words within them

- **Role**: a directory, by its absolute path, holding a role's rules
  (CLAUDE.md) and skills (.claude/skills), which a worker starts with.
- **Issue reference**: an issue named as `checkout#n`, read in one place;
  a malformed one is an error, never issue 0.
- **Filed from**: the issue another was filed from, kept by the tracker
  when it is added: filed again on the owner's answer, or to carry out
  his overrule of a Decided record made there. The tracker answers an
  issue's follow-ups and a record's overrules from it.
- **Hold**: a worker's hold of a resource across commands (`worker hold`),
  until `worker release` or its worker ends.
- **In flight**: a checkout's promotion or cut from its lock taken until
  it is recorded, in a phase: gating, listing (its mutants), pushing,
  releasing (a cut's `wait`), finishing (a cut's tag, install, proof). Its lock says the phase: the
  tick and doctor read one answer. One queued is not in flight.
- **Verdict**: whether a ready issue starts now, or what holds it, each
  reason of a kind (claim, blocker, not before, cap, kit, role, memory,
  disk): decided once, by the start, which the tick starts by and doctor
  shows.
- **Look**: the watch's reading of doctor's findings, with no model.
- **Episode**: one condition doctor finds, while it stands.
- **Round**: a brief, an hour (`round_bound`), and the watch's report on
  one episode.
- **Notice**: what factorium sends the owner on Feishu: an ask (an issue
  waiting for him), a human item (his part of a watch report), a part
  of the daily digest of Decided records, an inbox card or a look, a goal
  done or not moving, a tell, a reply, or a tap's answer; each sent once
  by its key
  ([ADR 0046](docs/adr/0046-every-message-to-the-owner-is-sent-once-by-key-and-tried-again.md)).
  The owner answers it there, by its buttons or a reply quoting it, each
  answer applied once as his command
  ([ADR 0041](docs/adr/0041-the-owner-s-answers-on-feishu-are-heard-by-listeners-the-daemon-keeps.md)).

  The tick only queues a notice, or a card's replacement; the sender, one
  task beside the ticks, calls Feishu
  ([ADR 0064](docs/adr/0064-the-calls-to-feishu-run-beside-the-ticks.md)).

  An answer that acted on an issue is then followed on it, and replied to
  as its work goes
  ([ADR 0043](docs/adr/0043-the-owner-is-told-on-feishu-how-the-agent-answered-him.md)).

  A **tell** is what a session run in `owner_chat_dir` said to him, read
  by the tick from its file: a turn's final message, or a question it
  asks; never a turn the owner chat typed. His reply quoting it goes to
  the owner chat
  ([ADR 0045](docs/adr/0045-factorium-reads-what-control-center-sessions-say-to-the-owner-from-their-files.md)).

  An **inbox card** is what is new to him in lightbox, a line a
  project, sent daily with the digest. A **look** is a review an agent
  waits on, sent at once
  ([ADR 0055](docs/adr/0055-the-owner-is-sent-what-waits-in-lightbox-daily-and-a-review-awaited-at-once.md)).
- **Owner chat**: the owner's Feishu messages that quote no card, each
  chat's typed, one turn at a time, into one interactive Claude Code
  session in `owner_chat_dir`, in a backend terminal he can watch and type in,
  resumed until he says `/new`
  ([ADR 0042](docs/adr/0042-the-owner-s-unquoted-messages-are-answered-by-a-session-in-his-control-center.md)).
- **doctor**: not a concept of its own: the findings computed from the
  database and the host's readings, each with how to fix it. It is the
  watch's look and the operator's view.
