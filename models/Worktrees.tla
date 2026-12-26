------------------------------ MODULE Worktrees ------------------------------
(***************************************************************************)
(* An issue's attempts and their worktrees (ADR 0021), as                  *)
(* factorium keeps them: crates/factorium/src/kept.rs decides what a      *)
(* worktree holds, which one a start resumes, which one an open issue     *)
(* owns and how one is abandoned; life.rs starts and ends a worker;       *)
(* issues.rs runs `issue start-over` and `issue close`; line.rs lands.    *)
(*                                                                         *)
(* One issue, up to A attempts. A worktree is named by the attempt that   *)
(* made it (`factorium/<checkout>-<n>-<t>`): tree t. Work is tokens, each *)
(* made once by a worker (a change in its worktree), then committed on    *)
(* its branch, merged onto proving, or kept on `<branch>-abandoned`.      *)
(* What the database holds (the issue, its attempts) and what the disk    *)
(* and the remote hold (worktrees, branches, the proving tip, readable or *)
(* not) are one state `s`; the processes acting on it are the daemon (a   *)
(* tick's start; the landing, its line), and the CLI commands start-over, *)
(* close and discard, each its own process (the daemon's discard and its  *)
(* own close, beside its ticks, too). Each step a process takes is        *)
(* one action, named as the code names it; any process may die between   *)
(* two of its steps (`Dies` names where), and comes back idle: the       *)
(* daemon, dead, first frees a start it died in (Free). All of them       *)
(* interleave, and a worker's own steps (its changes and commits,         *)
(* failing) with everything.                                              *)
(*                                                                         *)
(* A start and the commands that abandon a worktree hold the issue's      *)
(* claim (issue.claim, factorium#189), one at a time: a start from its    *)
(* take to its worker recorded or undone, a command from its read to its  *)
(* act's end. A claim whose process died, the next tick clears.           *)
(*                                                                         *)
(* `Bug` names a broken variant (BrokenVariants below); "none" is the     *)
(* code as it is. `models/worktrees.sh broken` shows each property        *)
(* failing on its variant.                                                *)
(*                                                                         *)
(* Each step is an operator from a state to the next (a guard `...G`, and *)
(* `...F`, what it does), so a trace's records, each a whole command or a *)
(* whole tick, are those steps in order with no other between (TraceNext).*)
(***************************************************************************)
EXTENDS Integers, FiniteSets, TLC

CONSTANTS
    A,          \* attempts: 1..A, and so trees 1..A
    W,          \* work tokens a worker makes: 1..W
    Dies,       \* the points (a process's `at`) it may die at
    Bug,        \* "none", or a broken variant
    Depth       \* a bound on the steps a model check explores

Attempts == 1..A
Trees == 1..A
Procs == {"daemon", "land", "over", "close", "discard"}
CLIs == {"over", "close", "discard"}
Idle == [at |-> "idle", a |-> 0, t |-> 0]
None == [t \in Trees |-> {}]
No == [t \in Trees |-> FALSE]

\* The state before anything happens: an issue, ready, never taken.
Start0 == [
    status   |-> "ready",                     \* the issue: ready, human (waits for a person), closed
    taken    |-> 0,                           \* issue.worker: the attempt whose worker holds it
    attempts |-> 0,                           \* issue.attempts
    started  |-> [a \in Attempts |-> 0],      \* Started.worktree of attempt a: its tree (0: none recorded)
    live     |-> [a \in Attempts |-> FALSE],  \* attempt a's worker is at work (its session up)
    disk     |-> No,                          \* tree t's worktree is on disk
    dirty    |-> None,                        \* its changes not committed
    hasbr    |-> No,                          \* its branch exists
    br       |-> None,                        \* what its branch holds
    kept     |-> None,                        \* what `<its branch>-abandoned` holds
    proving  |-> {},                          \* what the proving tip holds
    tipok    |-> TRUE,                        \* the proving tip can be read (fetched)
    made     |-> {},                          \* every token a worker made (no code holds this)
    claim    |-> "",                          \* issue.claim: the process that holds it ("": none)
    pc       |-> [p \in Procs |-> Idle]]      \* where each process is: its step, attempt, tree

VARIABLES
    s,      \* the state, as above
    last    \* the last step and what it read: for the properties

vars == <<s, last>>

TypeOK ==
    /\ s.status \in {"ready", "human", "closed"}
    /\ s.taken \in 0..A /\ s.attempts \in 0..A
    /\ \A a \in Attempts : s.started[a] \in 0..a
    /\ \A t \in Trees : s.dirty[t] # {} => s.disk[t]
    /\ \A t \in Trees : s.disk[t] => s.hasbr[t]
    /\ s.claim \in {""} \cup Procs

Init == s = Start0 /\ last = [act |-> "init", p |-> "", t |-> 0, tip |-> TRUE, removed |-> FALSE]

-----------------------------------------------------------------------------
(* What kept.rs reads.                                                     *)

\* last_started: the last attempt recorded started (0: none).
LastStarted(S) ==
    LET st == {a \in Attempts : S.started[a] # 0}
    IN IF st = {} THEN 0 ELSE CHOOSE a \in st : \A b \in st : b <= a
\* The tree it works in (0: none).
LastTree(S) == IF LastStarted(S) = 0 THEN 0 ELSE S.started[LastStarted(S)]

\* holds_own: commits of its branch not on the proving tip, the tip read or
\* not (`tip`: whether it was), or changes not committed. What cannot be
\* read is held: an unread tip, a branch that is gone.
Committed(S, t, tip) ==
    IF ~tip THEN Bug # "release_unknown"
    ELSE ~S.hasbr[t] \/ S.br[t] \ S.proving # {}
HoldsOwn(S, t, tip) ==
    \/ Committed(S, t, tip)
    \/ S.disk[t] /\ S.dirty[t] # {} /\ Bug # "ignore_dirty"

\* orphaned: tree t, as git lists it on its branch, on disk or gone from it
\* (Gone), that no open issue's attempt
\* owns: its issue closed; or its last started attempt works in another,
\* and t is no newer attempt's, still starting. Either way no started
\* worker not ended works in it (a start's on an issue closed meanwhile,
\* before its last look ends it).
InUse(S, t) == \E a \in Attempts : S.live[a] /\ S.started[a] = t /\ Bug # "orphan_live"
Orphaned(S, t) ==
    /\ S.hasbr[t] /\ ~InUse(S, t)
    /\ \/ S.status = "closed" /\ Bug # "closed_unfound"
       \/ /\ S.status # "closed"
          /\ t # (IF Bug = "orphan_by_attempt" THEN LastStarted(S) ELSE LastTree(S))
          /\ S.taken # t

\* ADR 0021: an open issue owns one worktree, its last started attempt's.
Owner(S, t) == S.status # "closed" /\ t # 0 /\ t = LastTree(S)

\* remove_worktree: Orca removes it with its terminals, git forgets it and
\* deletes its branch.
Remove(S, t) == [S EXCEPT !.disk[t] = FALSE, !.dirty[t] = {}, !.hasbr[t] = FALSE, !.br[t] = {}]

\* The issue's claim (ClaimIssue, TakeIssue): free, p takes it; held,
\* p is refused. (Broken, `unclaimed`: no process claims it.)
Unclaimed(S) == S.claim = ""
Claim(S, p) == [S EXCEPT !.claim = IF Bug = "unclaimed" THEN "" ELSE p]
\* p is done (UnclaimIssue): idle, its claim freed if it holds it still.
Done(S, p) == [S EXCEPT !.pc[p] = Idle, !.claim = IF @ = p THEN "" ELSE @]

-----------------------------------------------------------------------------
(* The daemon's start (life.rs begin_start, take_up_start; kept.rs         *)
(* next_worktree): its take and its worktree beside the ticks, the rest a  *)
(* later tick's.                                                           *)

\* The start takes the issue: the proving tip is fetched first (unread, the
\* start refuses and takes nothing), then TakeIssue counts an attempt.
TakeG(S) == /\ S.pc.daemon.at = "idle" /\ Unclaimed(S)
            /\ S.status = "ready" /\ S.taken = 0 /\ S.attempts < A
            /\ (S.tipok \/ Bug = "start_unknown")
TakeF(S) == LET a == S.attempts + 1 IN
            [Claim(S, "daemon") EXCEPT !.attempts = a, !.taken = a, !.pc.daemon = [at |-> "taken", a |-> a, t |-> 0]]

\* next_worktree: the worktree its last attempt kept (on disk, holding work
\* that is nowhere else against the tip it read), else one Orca makes on a
\* new branch from the tip.
DecideG(S) == S.pc.daemon.at = "taken"
DecideF(S) ==
    LET a == S.pc.daemon.a  lt == LastTree(S) IN
    IF lt # 0 /\ S.disk[lt] /\ HoldsOwn(S, lt, TRUE)
    THEN [S EXCEPT !.pc.daemon = [at |-> "made", a |-> a, t |-> lt]]
    ELSE [S EXCEPT !.disk[a] = TRUE, !.hasbr[a] = TRUE, !.br[a] = S.proving, !.dirty[a] = {},
                   !.pc.daemon = [at |-> "made", a |-> a, t |-> a]]

\* A later tick takes the start up. Its brief is written and its session
\* opens, unless a person's stop moved its issue meanwhile: the start ends
\* there, its issue free, and the worktree made for it (not one it
\* resumes) goes, whatever the tip: nobody worked in it (release_unopened).
OpenG(S) == S.pc.daemon.at = "made" /\ S.status = "ready"
OpenF(S) == [S EXCEPT !.pc.daemon.at = "opened"]
DropG(S) == S.pc.daemon.at = "made" /\ S.status # "ready"
DropRm(S) == S.pc.daemon.t = S.pc.daemon.a /\ S.disk[S.pc.daemon.t]
DropF(S) == LET a == S.pc.daemon.a
                S1 == IF DropRm(S) THEN Remove(S, a) ELSE S
            IN Done([S1 EXCEPT !.taken = IF @ = a THEN 0 ELSE @], "daemon")

\* It is recorded started (StartWorker): at work;
\* the start frees its claim. An issue a person's stop (`issue close`,
\* `issue wait-for-human`) moved meanwhile found no started worker to end:
\* the start ends it first (stopped_meanwhile).
RecordG(S) == S.pc.daemon.at = "opened"
RecordF(S) == LET a == S.pc.daemon.a
                  S1 == [S EXCEPT !.started[a] = S.pc.daemon.t, !.live[a] = TRUE]
              IN IF S.status = "ready" THEN Done(S1, "daemon")
                 ELSE [S1 EXCEPT !.pc.daemon.at = "stopping"]
\* stopped_meanwhile: the worker ends as the stop would have ended it, its
\* worktree kept, its issue free (a closed one is free already).
StopG(S) == S.pc.daemon.at = "stopping"
StopF(S) == LET a == S.pc.daemon.a IN
            Done([S EXCEPT !.live[a] = FALSE, !.taken = IF @ = a THEN 0 ELSE @], "daemon")

\* Its worktree is not made, or its session does not open (open_session
\* refuses): the issue is released
\* (ReleaseIssue), the worktree next_worktree made or resumed left as it
\* is: no attempt is recorded started in it.
UnopenedG(S) == S.pc.daemon.at \in {"taken", "opened"}
UnopenedF(S) == Done([S EXCEPT !.taken = 0], "daemon")

\* Its session does not open: undo_start frees the issue and releases the
\* worktree (finish: it goes unless it holds work of its own, against the
\* tip read now).
UndoRm(S) == ~HoldsOwn(S, S.pc.daemon.t, S.tipok)
UndoF(S) == LET t == S.pc.daemon.t
                S1 == IF UndoRm(S) THEN Remove(S, t) ELSE S
            IN Done([S1 EXCEPT !.taken = 0], "daemon")

\* The daemon starts again after it died (daemon/process.rs daemon_start, life.rs
\* free_unstarted): no start is under way, so an issue taken by an attempt
\* never recorded started is free again, and the worktree that attempt
\* made, if it made one, goes as undo_start's does: unless it holds work of
\* its own, against the tip read now, or, half written or whole, had no
\* session opened in it (no brief: `a` of the dead daemon's pc, Die); the
\* start's claim, the dead
\* daemon's, goes with it. A worker it died before its start's last look
\* could end (stopped_meanwhile), recorded started on an issue a person's
\* stop moved meanwhile, it ends as that look would have, its worktree
\* kept (stop_left).
FreeG(S) == S.pc.daemon.at = "dead"
Unstarted(S) == S.taken # 0 /\ S.started[S.taken] = 0 /\ Bug # "no_free"
NoBrief(S) == S.pc.daemon.a # 0
FreeRm(S) == Unstarted(S) /\ S.disk[S.taken] /\ (NoBrief(S) \/ ~HoldsOwn(S, S.taken, S.tipok))
LeftBehind(S, a) == /\ S.started[a] # 0 /\ (S.live[a] \/ S.taken = a)
                    /\ S.status # "ready" /\ Bug # "no_stop"
FreeF(S) == LET S1 == IF FreeRm(S) THEN Remove(S, S.taken) ELSE S IN
            [S1 EXCEPT !.taken = IF Unstarted(S) \/ (@ # 0 /\ LeftBehind(S, @)) THEN 0 ELSE @,
                       !.live = [a \in Attempts |-> @[a] /\ ~LeftBehind(S, a)],
                       !.pc.daemon = Idle,
                       !.claim = IF @ = "daemon" THEN "" ELSE @]

-----------------------------------------------------------------------------
(* A worker's own steps, in the worktree its attempt works in.             *)

Tree(S, a) == S.started[a]
EditG(S, a) == S.live[a] /\ S.disk[Tree(S, a)] /\ Cardinality(S.made) < W
EditF(S, a) == LET t == Tree(S, a)  n == Cardinality(S.made) + 1 IN
               [S EXCEPT !.dirty[t] = @ \cup {n}, !.made = @ \cup {n}]
CommitG(S, a) == S.live[a] /\ S.disk[Tree(S, a)] /\ S.dirty[Tree(S, a)] # {}
CommitF(S, a) == LET t == Tree(S, a) IN
                 [S EXCEPT !.br[t] = @ \cup S.dirty[t], !.dirty[t] = {}]
\* Its session dies (or it escalates): no longer at work, its issue still held.
FailG(S, a) == S.live[a]
FailF(S, a) == [S EXCEPT !.live[a] = FALSE]

\* It ends keeping its worktree, its issue free again: `issue
\* wait-for-human` (waiting for a person), `watch restart` of one whose
\* session is gone (ready).
EndsG(S, a) == S.taken = a /\ S.started[a] # 0 /\ S.status # "closed"
EndsF(S, a, st) == [S EXCEPT !.live[a] = FALSE, !.taken = 0, !.status = st]
\* `issue wait-for-human` while a start is under way (it takes no claim):
\* the worker on it is not started, so none ends; the start ends it.
HoldG(S) == S.status = "ready" /\ S.taken # 0 /\ S.started[S.taken] = 0
HoldF(S) == [S EXCEPT !.status = "human"]
\* `issue ready`.
ReadyG(S) == S.status = "human"
ReadyF(S) == [S EXCEPT !.status = "ready"]

\* Landing (line.rs): `worker done`; the branch merged onto the proving
\* tip, gated green, pushed; the worker ends landed, its issue closes.
LandG(S, a) == /\ S.live[a] /\ S.taken = a /\ S.tipok
               /\ S.pc.land.at = "idle"
LandF(S, a) == LET t == Tree(S, a) IN
               [S EXCEPT !.proving = @ \cup S.br[t], !.live[a] = FALSE, !.status = "closed",
                         !.taken = 0, !.pc.land = [at |-> "landed", a |-> a, t |-> t]]
\* `worker done --no-landing`, then the tick's finish_unlanded: its issue
\* closes (CloseIssue: the worker and the claim cleared), no gate run;
\* then it ends, its worktree going as a landing's does.
UnlandG(S, a) == S.live[a] /\ S.taken = a /\ S.pc.land.at = "idle"
UnlandF(S, a) == [S EXCEPT !.live[a] = FALSE, !.status = "closed", !.taken = 0, !.claim = "",
                           !.pc.land = [at |-> "landed", a |-> a, t |-> Tree(S, a)]]
\* Then its worktree goes, unless it holds work of its own (release_worker).
ReleaseG(S) == S.pc.land.at = "landed"
ReleaseRm(S) == ~HoldsOwn(S, S.pc.land.t, S.tipok)
ReleaseF(S) == LET S1 == IF ReleaseRm(S) THEN Remove(S, S.pc.land.t) ELSE S IN
               [S1 EXCEPT !.pc.land = Idle]

-----------------------------------------------------------------------------
(* The CLI commands (issues.rs, kept.rs).                                  *)

\* `issue start-over`: its claim refused while a worker is on the issue;
\* else the worktree its last attempt kept (kept_now: against the tip as
\* read now, unread meaning held) is abandoned, unless a started worker
\* not ended works in it (one a closed issue's start just recorded).
\* (Under its claim no start changes what it read, so the claim and the
\* read are one step.)
OverG(S) == LET lt == LastTree(S) IN
            /\ S.pc.over.at = "idle" /\ Unclaimed(S)
            /\ (S.taken = 0 \/ Bug = "start_over_live")
            /\ lt # 0 /\ S.disk[lt] /\ HoldsOwn(S, lt, S.tipok) /\ ~InUse(S, lt)
OverF(S) == [Claim(S, "over") EXCEPT !.pc.over = [at |-> "commit", a |-> LastStarted(S), t |-> LastTree(S)]]

\* `issue close`, under its claim: the worktree its last attempt left on
\* disk (left), if any, is abandoned once the issue closes. With none, it
\* just closes (a worker on it ends, its worktree released: there is none
\* on disk). Closed, the issue holds no claim: it takes no start. A start's
\* claim does not refuse it (the owner's stop wins): it just closes,
\* abandoning nothing, and the start ends its worker (StopF).
CloseG(S) == S.pc.close.at = "idle" /\ Unclaimed(S) /\ S.status # "closed"
CloseStartingG(S) == S.pc.close.at = "idle" /\ S.claim = "daemon" /\ S.status # "closed"
Left(S) == IF LastTree(S) # 0 /\ S.disk[LastTree(S)] THEN LastTree(S) ELSE 0
Shut(S) == [S EXCEPT !.status = "closed", !.taken = 0, !.live = [a \in Attempts |-> FALSE], !.claim = ""]
CloseF(S) == IF Left(S) = 0 THEN Shut(S)
             ELSE [Claim(S, "close") EXCEPT !.pc.close = [at |-> "close", a |-> LastStarted(S), t |-> Left(S)]]
\* abandon's first steps for a close: its comment, then the close (a worker
\* on it ends, keeping its worktree).
ShutG(S) == S.pc.close.at = "close"
ShutF(S) == [Shut(S) EXCEPT !.pc.close.at = IF Bug = "close_no_keep" THEN "remove" ELSE "commit"]

\* `discard <worktree>`: one doctor finds that no open issue owns, found
\* again under the claim of its issue, if open.
DiscardG(S, t) == /\ S.pc.discard.at = "idle" /\ Orphaned(S, t)
                  /\ (S.status = "closed" \/ Unclaimed(S))
DiscardF(S, t) == LET S1 == IF S.status = "closed" THEN S ELSE Claim(S, "discard") IN
                  [S1 EXCEPT !.pc.discard = [at |-> "commit", a |-> LastStarted(S), t |-> t]]

\* abandon, by p: its uncommitted changes committed (a worktree gone from
\* disk has none), its branch kept as `-abandoned` at HEAD, or at its own
\* tip if the worktree is gone (refused if the branch is gone too), the
\* worktree removed with its branch (the backend refuses one with changes
\* made since its commit: none has any, NoneMadeSince); then p frees its claim. A worktree a
\* started worker not ended works in it does not touch (refused, at its
\* commit and at its removal): a start on a closed issue, which no claim
\* holds, may record its worker after a discard's find. The daemon's own
\* close (Removal::BesideTicks) sets the worktree aside at once and git
\* forgets it beside the ticks: a daemon that dies between leaves it as
\* one that died here and a worktree Gone do, its branch kept already.
AbCommitG(S, p) == S.pc[p].at = "commit"
AbCommitF(S, p) ==
    LET t == S.pc[p].t IN
    IF ~S.hasbr[t] \/ InUse(S, t) THEN Done(S, p)
    ELSE IF Bug = "abandon_no_commit" THEN [S EXCEPT !.pc[p].at = "keep"]
    ELSE [S EXCEPT !.br[t] = @ \cup S.dirty[t], !.dirty[t] = {}, !.pc[p].at = "keep"]
AbKeepG(S, p) == S.pc[p].at = "keep"
AbKeepF(S, p) == LET t == S.pc[p].t IN
                 IF ~S.hasbr[t] THEN Done(S, p)     \* nothing is left to keep
                 ELSE IF Bug = "gone_no_keep" /\ ~S.disk[t] THEN [S EXCEPT !.pc[p].at = "remove"]
                 ELSE [S EXCEPT !.kept[t] = S.br[t], !.pc[p].at = "remove"]
AbRemoveG(S, p) == S.pc[p].at = "remove"
\* Its removal is refused, too, once a worker was recorded started in it
\* since the abandon began (its `a`: the last attempt started then), even
\* one ended since: what it made after the commit is not kept.
StartedSince(S, p) == \E a \in Attempts : a > S.pc[p].a /\ S.started[a] = S.pc[p].t
AbRemoveF(S, p) == LET t == S.pc[p].t IN
                   IF InUse(S, t) \/ StartedSince(S, p) THEN Done(S, p) ELSE Done(Remove(S, t), p)

\* What an abandon removes holds no change made since its commit, so the
\* backend's refusal of one never leaves it half done.
NoneMadeSince == \A p \in CLIs : LET t == s.pc[p].t IN
    (AbRemoveG(s, p) /\ ~InUse(s, t) /\ ~StartedSince(s, p)) => s.dirty[t] = {}

-----------------------------------------------------------------------------
(* The steps, each with what it read for the properties.                   *)

Did(S2, act, p, t, tip, removed) ==
    s' = S2 /\ last' = [act |-> act, p |-> p, t |-> t, tip |-> tip, removed |-> removed]
Plain(S2, act, p, t) == Did(S2, act, p, t, TRUE, FALSE)

Take == TakeG(s) /\ Did(TakeF(s), "take", "daemon", 0, s.tipok, FALSE)
Decide == DecideG(s) /\ Plain(DecideF(s), "decide", "daemon", DecideF(s).pc.daemon.t)
Open == OpenG(s) /\ Plain(OpenF(s), "open", "daemon", s.pc.daemon.t)
Drop == DropG(s) /\ Did(DropF(s), "drop", "daemon", s.pc.daemon.t, TRUE, DropRm(s))
Record == RecordG(s) /\ Plain(RecordF(s), "record", "daemon", s.pc.daemon.t)
Undo == RecordG(s) /\ Did(UndoF(s), "undo", "daemon", s.pc.daemon.t, s.tipok, UndoRm(s))
Stop == StopG(s) /\ Plain(StopF(s), "stop", "daemon", s.pc.daemon.t)
Unopened == UnopenedG(s) /\ Plain(UnopenedF(s), "unopened", "daemon", s.pc.daemon.t)
Hold == HoldG(s) /\ Plain(HoldF(s), "hold", "cli", 0)
Unland(a) == UnlandG(s, a) /\ Plain(UnlandF(s, a), "unland", "land", Tree(s, a))
CloseStarting == CloseStartingG(s) /\ Plain(Shut(s), "close", "close", 0)
Free == FreeG(s) /\ Did(FreeF(s), "free", "daemon", s.taken, s.tipok \/ NoBrief(s), FreeRm(s))
Edit(a) == EditG(s, a) /\ Plain(EditF(s, a), "edit", "worker", Tree(s, a))
Commit(a) == CommitG(s, a) /\ Plain(CommitF(s, a), "commit", "worker", Tree(s, a))
Fail(a) == FailG(s, a) /\ Plain(FailF(s, a), "fail", "worker", Tree(s, a))
Ends(a) == EndsG(s, a) /\ \E st \in {"ready", "human"} : Plain(EndsF(s, a, st), "ends", "cli", Tree(s, a))
Ready == ReadyG(s) /\ Plain(ReadyF(s), "ready", "cli", 0)
Land(a) == LandG(s, a) /\ Plain(LandF(s, a), "land", "land", Tree(s, a))
Release == ReleaseG(s) /\ Did(ReleaseF(s), "release", "land", s.pc.land.t, s.tipok, ReleaseRm(s))
Over == OverG(s) /\ Plain(OverF(s), "over", "over", LastTree(s))
Close == CloseG(s) /\ Plain(CloseF(s), "close", "close", Left(s))
ShutStep == ShutG(s) /\ Plain(ShutF(s), "shut", "close", s.pc.close.t)
Discard(t) == DiscardG(s, t) /\ Plain(DiscardF(s, t), "discard", "discard", t)
\* (A step with a worker in its worktree changes nothing of it it works
\* with: refused, or keeping a branch of its commits; t is 0.)
Touched(p) == IF InUse(s, s.pc[p].t) THEN 0 ELSE s.pc[p].t
Removed(p) == IF StartedSince(s, p) THEN 0 ELSE Touched(p)
Abandon(p) ==
    \/ AbCommitG(s, p) /\ Plain(AbCommitF(s, p), "ab_commit", p, Touched(p))
    \/ AbKeepG(s, p) /\ Plain(AbKeepF(s, p), "ab_keep", p, Touched(p))
    \/ AbRemoveG(s, p) /\ Plain(AbRemoveF(s, p), "ab_remove", p, Removed(p))

\* The tick clears a claim whose process died (it holds it, idle):
\* next_issue, ClaimIssue's callers (clear_dead_claim).
ClearG(S) == S.claim # "" /\ S.pc[S.claim].at = "idle" /\ S.pc.daemon.at = "idle"
Clear == ClearG(s) /\ Plain([s EXCEPT !.claim = ""], "clear", "daemon", 0)

\* The proving tip becomes readable, or not (the remote, the network).
Tip == Plain([s EXCEPT !.tipok = ~@], "tip", "", 0)

\* The directory of a worktree no open issue owns goes from outside (a
\* person, a cleanup), with nothing uncommitted in it; git lists it still,
\* and its branch stands.
Gone(t) == /\ s.disk[t] /\ Orphaned(s, t) /\ s.dirty[t] = {}
           /\ Plain([s EXCEPT !.disk[t] = FALSE], "gone", "", t)

\* A process dies where `Dies` allows, and comes back idle: the daemon
\* (its start and its landing alike), dead until it starts again (Free),
\* or a CLI command. One dead before it wrote its start's brief leaves none.
Die ==
    \/ /\ s.pc.daemon.at \in Dies \/ s.pc.land.at \in Dies
       /\ Plain([s EXCEPT !.pc.daemon = [Idle EXCEPT !.at = "dead", !.a = IF s.pc.daemon.at \in {"taken", "made"} THEN s.pc.daemon.a ELSE 0],
                       !.pc.land = Idle], "die", "daemon", 0)
    \/ \E p \in CLIs : s.pc[p].at \in Dies /\ Plain([s EXCEPT !.pc[p] = Idle], "die", p, 0)

Next ==
    \/ Take \/ Decide \/ Open \/ Drop \/ Record \/ Undo \/ Stop \/ Unopened \/ Free \/ Release \/ Ready \/ Hold
    \/ Over \/ Close \/ CloseStarting \/ ShutStep \/ Tip \/ Die \/ Clear
    \/ \E a \in Attempts : Edit(a) \/ Commit(a) \/ Fail(a) \/ Ends(a) \/ Land(a) \/ Unland(a)
    \/ \E t \in Trees : Discard(t) \/ Gone(t)
    \/ \E p \in CLIs : Abandon(p)

Spec == Init /\ [][Next]_vars

View == s
Shallow == TLCGet("level") < Depth

-----------------------------------------------------------------------------
(* A trace's steps: each record is one whole command, tick or worker's     *)
(* step, the code's steps of it in order with nothing between, from idle   *)
(* to idle (crates/factorium/tests/scenarios/fixture/kept_trace.rs).       *)

\* `last` of a record: its event, the process whose rule it is held to, the
\* worktree it acts on, the tip it read, and whether a landing removed the
\* worktree. S is the state after it, in which a start-over's or a close's
\* worktree is still the last started attempt's. A record does not say
\* which worktree a discard took (0).
Step(e, S) == [
    act     |-> IF e = "start" THEN "take" ELSE e,
    p       |-> IF e = "start-over" THEN "over" ELSE IF e = "discard" THEN "discard" ELSE "",
    t       |-> IF e = "discard" THEN 0 ELSE LastTree(S),
    tip     |-> S.tipok,
    removed |-> e = "land" /\ LastTree(S) # 0 /\ ~S.disk[LastTree(S)]]
Whole(S2, e) == s' = S2 /\ last' = Step(e, S2)

\* A record's state as the model's (truefit.toml's mappings), its processes
\* idle between steps; its lists as sets.
Set(q) == {q[i] : i \in DOMAIN q}
Recorded(r) == [
    status   |-> r.state.status,
    taken    |-> r.state.taken,
    attempts |-> r.state.attempts,
    started  |-> [a \in Attempts |-> r.state.started[a]],
    live     |-> [a \in Attempts |-> r.state.live[a]],
    disk     |-> [t \in Trees |-> r.state.disk[t]],
    dirty    |-> [t \in Trees |-> Set(r.state.dirty[t])],
    hasbr    |-> [t \in Trees |-> r.state.hasbr[t]],
    br       |-> [t \in Trees |-> Set(r.state.br[t])],
    kept     |-> [t \in Trees |-> Set(r.state.kept[t])],
    proving  |-> Set(r.state.proving),
    tipok    |-> r.state.tipok,
    made     |-> Set(r.state.made),
    claim    |-> "",
    pc       |-> [p \in Procs |-> Idle]]

Abandoned(S, p) == AbRemoveF(AbKeepF(AbCommitF(S, p), p), p)
TraceNext ==
    \/ /\ TakeG(s) /\ DecideG(TakeF(s)) /\ OpenG(DecideF(TakeF(s)))
       /\ LET S1 == OpenF(DecideF(TakeF(s))) IN
          RecordG(S1) /\ (Whole(RecordF(S1), "start") \/ Whole(UndoF(S1), "undo"))
    \/ \E a \in Attempts :
        \/ EditG(s, a) /\ Whole(EditF(s, a), "edit")
        \/ CommitG(s, a) /\ Whole(CommitF(s, a), "commit")
        \/ FailG(s, a) /\ Whole(FailF(s, a), "fail")
        \/ EndsG(s, a) /\ \E st \in {"ready", "human"} : Whole(EndsF(s, a, st), "ends")
        \/ LandG(s, a) /\ Whole(ReleaseF(LandF(s, a)), "land")
    \/ ReadyG(s) /\ Whole(ReadyF(s), "ready")
    \/ OverG(s) /\ Whole(Abandoned(OverF(s), "over"), "start-over")
    \/ CloseG(s) /\ LET S1 == CloseF(s) IN
        IF S1.pc.close.at = "idle" THEN Whole(S1, "close") ELSE Whole(Abandoned(ShutF(S1), "close"), "close")
    \/ \E t \in Trees : DiscardG(s, t) /\ Whole(Abandoned(DiscardF(s, t), "discard"), "discard")
    \/ Whole([s EXCEPT !.tipok = ~@], "tip")

-----------------------------------------------------------------------------
(* The properties, in ADR 0021's words.                                    *)

\* Work is never lost: what a worker made, and that is nowhere else, is in
\* a worktree on disk, on a branch, or on a kept `-abandoned` branch.
WorkNeverLost ==
    s.made \subseteq s.proving
                     \cup UNION {s.dirty[t] : t \in {u \in Trees : s.disk[u]}}
                     \cup UNION {s.br[t] : t \in {u \in Trees : s.hasbr[u]}}
                     \cup UNION {s.kept[t] : t \in Trees}

\* An open issue owns one worktree, its last started attempt's (attempt
\* 1's when a later one resumed it), whatever attempt its branch names:
\* doctor never names that one, and a worker at work works in it.
OneOwner ==
    s.status # "closed" /\ LastTree(s) # 0 =>
        /\ ~Orphaned(s, LastTree(s))
        /\ \A a \in Attempts : s.live[a] => Tree(s, a) = LastTree(s)

\* When the proving tip cannot be read, what a worktree holds is unknown,
\* so it is held: no worktree goes on the test that it holds nothing (a
\* worker that ends, a start undone), and a start takes nothing. (An
\* abandon removes one with its branch kept, whatever the tip.)
HeldWhenUnknown ==
    [][ ~last'.tip => last'.act # "take" /\ ~last'.removed ]_vars

\* Start-over only while no worker is on the issue; neither it nor discard
\* touches a worktree a worker is on (at work, or starting in it).
Busy(S, t) == \E a \in Attempts :
    \/ (S.taken = a \/ S.live[a]) /\ S.started[a] = t
    \/ S.taken = a /\ S.pc.daemon.a = a /\ S.pc.daemon.t = t
NoStartOverUnderWorker ==
    [][ last'.act # "die" =>
        /\ last'.p = "over" => s.taken = 0
        /\ last'.p \in {"over", "discard"} /\ last'.t # 0 => ~Busy(s, last'.t) ]_vars

\* Every worktree no open issue owns is a doctor finding once the tick is
\* over: between ticks, with no start of the daemon's under way. (One an
\* abandon set aside is found the same way, and left to the tick's discard
\* to finish: set_aside.)
DoctorFinds ==
    s.pc.daemon.at = "idle" =>
        \A t \in Trees : s.hasbr[t] /\ ~Owner(s, t) => Orphaned(s, t)

\* The broken variants, each of the code as it could break, and the
\* property it breaks (`models/worktrees.sh broken`).
BrokenVariants == [
    close_no_keep     |-> "WorkNeverLost",          \* close removes the worktree, its branch not kept (#124)
    abandon_no_commit |-> "WorkNeverLost",          \* abandon keeps the branch, its changes not committed
    gone_no_keep      |-> "WorkNeverLost",          \* abandon keeps no branch of a worktree gone from disk
    ignore_dirty      |-> "WorkNeverLost",          \* holds_own reads no changes not committed
    orphan_by_attempt |-> "OneOwner",               \* owned by the attempt its branch names (#130)
    release_unknown   |-> "HeldWhenUnknown",        \* an unread tip counts as nothing committed
    start_unknown     |-> "HeldWhenUnknown",        \* a start takes the issue with the tip unread
    start_over_live   |-> "NoStartOverUnderWorker", \* start-over not refused under a worker
    unclaimed         |-> "NoStartOverUnderWorker", \* no claim: a start runs between a command's read and act (#189)
    closed_unfound    |-> "DoctorFinds",            \* doctor passes over a closed issue's worktree
    no_free           |-> "DoctorFinds",            \* a daemon starting again frees no start it died in (#190)
    orphan_live       |-> "NoStartOverUnderWorker", \* a closed issue's worktree a worker just started in is found
    no_stop           |-> "DoctorFinds"             \* a daemon starting again ends no worker a stop left
]
=============================================================================
