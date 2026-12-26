-------------------------------- MODULE Line --------------------------------
(***************************************************************************)
(* One checkout's line (ADR 0012, ADR 0019 and ADR 0023), as factorium     *)
(* moves it.                                                               *)
(*                                                                         *)
(* The remote (GitHub) holds `proving` and `base`. A commit is named by    *)
(* what it holds: the workers' branches merged onto the start tip, in      *)
(* order (<<>> is the start tip, <<1, 2>> worker 1's merge then worker     *)
(* 2's; a 0 after them, that merge with the records its gate regenerated   *)
(* amended into it). So one commit is an ancestor of another when it is a  *)
(* prefix of it, and merging a branch that a commit holds already is that  *)
(* commit itself (`git merge --no-ff` of a merged branch is "Already up to *)
(* date").                                                                 *)
(*                                                                         *)
(* Either branch may move outside factorium once (Outside). A push of      *)
(* Ahead onto proving needs both gates before promotion. On the base        *)
(* someone pushes `Out`. A promotion that finds the base not an ancestor   *)
(* of the proving tip merges it onto the tip (ADR 0034): the merge holds   *)
(* `Out` after what the tip holds, so ancestry is that of the commits      *)
(* without `Out`, and `Out` held by both (Ancestor).                       *)
(*                                                                         *)
(* The landings are stacked (ADR 0019; crates/domain/src/stack.rs,         *)
(* crates/factorium/src/line/stack.rs): every worker that asks to land is  *)
(* merged onto the merge below it, the first onto the proving tip; their   *)
(* gates run at once, beside the ticks; one push moves proving to the      *)
(* deepest merge whose gate and every gate below it are green, and each    *)
(* worker in it lands; the red above them is told then, and leaves with    *)
(* the layers above it. The stack is the store's: the daemon lets it go as *)
(* it starts, but one whose gates not ended all wait still (Die). Urgent   *)
(* landings, a held line, cuts held for an issue, merges that conflict and *)
(* branches that move are not modelled.                                    *)
(*                                                                         *)
(* The processes: the daemon (`factorium run`), and `factorium promote`    *)
(* from the CLI. `Daemons = {"d1"}` is the code: a daemon holds its pid    *)
(* file's lock for its life (crates/factorium/src/lock.rs), so a second is *)
(* refused, however close in time it starts; two (LineTwo.cfg) is what     *)
(* the lock rules out. A daemon's landings, promotion and cut run apart,   *)
(* each kind one at a time (ADR 0018; its tick's pass over the line:       *)
(* crates/factorium/src/line.rs, App::lines and App::carry). A gate, a     *)
(* cut's steps, a stacking's merge, a push and the making of a promotion's *)
(* or a cut's work dir (between its read and its next step) run beside the *)
(* ticks, so any step of another move or process goes between; a stacking  *)
(* or a push is one step here, taken as it reads the tip or takes effect,  *)
(* as what decides it changes nothing. What a tick records of a push that  *)
(* ended, or of a red, it does whole before another of its moves (InTick); *)
(* while a push of the stack runs or is recorded, the stack is let be. A   *)
(* daemon may die between any two steps (`Die`), and is started again with *)
(* nothing in flight and its stacks let go; its tick may fail on a store   *)
(* write the disk refuses (`Fail`): a push's records are taken again from  *)
(* the first by the next tick (a worker that ended landed already is let   *)
(* be), a red is dropped, the stack kept. Each push to the remote answers  *)
(* ok, refused (the tip it requires moved), or is lost: it took effect,    *)
(* and the daemon reads an error, as for a refusal.                        *)
(*                                                                         *)
(* What the store records (crates/domain/src/line.rs, stack.rs, worker.rs, *)
(* issue.rs, gate.rs) is one step each. A command the store refuses fails  *)
(* the daemon's tick (`failing`): doctor's finding of a tick that fails.   *)
(*                                                                         *)
(* `Bug` names a broken variant (BrokenVariants below); "none" is the code *)
(* as it is. `./models/line.sh broken` shows each property failing on its  *)
(* variant.                                                                *)
(***************************************************************************)
EXTENDS Integers, Sequences, FiniteSets, TLC

CONSTANTS
    Workers,    \* the workers of the checkout, by their slot
    Daemons,    \* the daemons that run at once (the code: one; two the lock rules out)
    MaxDones,   \* how often each worker runs `worker done`
    MaxDeaths,  \* how often a process dies or a tick fails
    MaxLost,    \* how many pushes' answers are lost, cuts left to another host,
                \* or gates ended without a verdict are run again
    EndSplit,   \* the worker's end recorded before its issue's close, as two steps
    Regenerates, \* a merge may take records its gate regenerates from the copy below
    Outside,    \* either branch may move outside factorium, once
    GateEnds,   \* a gate may end without a verdict
    Bug         \* "none", or a broken variant

CLI == "cli"
Procs == Daemons \cup {CLI}
None == <<0>>   \* no commit: no worker's slot is 0
Amended == 0    \* after a merge: its regenerated records amended into it
Ahead == -2     \* the commit pushed onto proving outside factorium
Out == -1       \* the commit pushed onto the base outside factorium

Range(s) == {s[i] : i \in DOMAIN s}
IsPrefix(a, b) == Len(a) <= Len(b) /\ SubSeq(b, 1, Len(a)) = a
Drop(s, x) == SelectSeq(s, LAMBDA y : y # x)
Below(s, i) == SubSeq(s, 1, i - 1)
\* `a` is an ancestor of `b` (git merge-base --is-ancestor): what `a` holds
\* but `Out` is a prefix of what `b` holds but `Out`, and `b` holds `Out` if `a` does.
NoOut(s) == SelectSeq(s, LAMBDA x : x # Out)
Ancestor(a, b) == IsPrefix(NoOut(a), NoOut(b)) /\ (Out \in Range(a) => Out \in Range(b))
\* The base `b` merged onto the tip `t`: `t`, then what of `b` it lacks.
Merge(t, b) == IF Out \in Range(b) /\ Out \notin Range(t) THEN Append(t, Out) ELSE t

VARIABLES
    proving,     \* the remote's proving tip
    base,        \* the remote's base tip
    fast,        \* the commits whose fast gate is recorded green (Gates)
    slow,        \* the trees whose slow gate is recorded green
    status,      \* status[w]: "working", "landing" (asks to land), "landed"
    asks,        \* the workers asking to land, the first to ask first
    dones,       \* how often each worker ran `worker done`
    closed,      \* the issues closed, by their worker
    unpromoted,  \* the line's landings not yet promoted, oldest first
    uncut,       \* the line's promotions not yet in a cut
    promoted,    \* the last promoted tip (None: none yet)
    red,         \* the proving tip whose slow gate went red (None: none)
    cuts,        \* the commits a cut made a version of
    stack,       \* the checkout's landing stack, the bottom first
    push,        \* push[d]: daemon d's push of the stack, or its red, in flight
    promotion,   \* promotion[p]: process p's promotion in flight
    cutting,     \* cutting[d]: daemon d's cut in flight
    lock,        \* who holds the promotion lock ("": none)
    deaths,      \* processes that died, and ticks that failed
    lost,        \* pushes whose answer was lost, cuts left to another host,
                 \* and gates ended without a verdict and run again
    failing,     \* the daemon's tick failed on a refused command
    told,        \* of each red told, the gates below its layer as it left
    ends,        \* ends[w]: how often the code ended worker w landed
    outside,     \* the commit pushed outside factorium (None: none)
    merging,     \* the outside tip or merge, recorded before its
                 \* push, until a promotion is recorded (None: none)
    tipEnded,    \* the proving tip whose slow gate ended without a
                 \* verdict GATE_ENDED_MAX times in a row (None: none)
    layerEnded   \* the workers whose fast gate did, on their branch as it is

vars == <<proving, base, fast, slow, status, asks, dones, closed, unpromoted,
          uncut, promoted, red, cuts, stack, push, promotion, cutting, lock,
          deaths, lost, failing, told, ends, outside, merging, tipEnded, layerEnded>>
noted == <<tipEnded, layerEnded>>

IdleD == [pc |-> "idle", ls |-> <<>>, k |-> 0, w |-> 0, below |-> {}]
IdleP == [pc |-> "idle", tip |-> None, from |-> None, base |-> None]
IdleC == [pc |-> "idle", commit |-> None]

Commit == Seq(Workers \cup {Amended, Out, Ahead})
Layer == [w : Workers, on : Commit, merged : Commit, regen : BOOLEAN,
          gate : {"runs", "green", "red", "ended"}, commit : Commit]

TypeOK ==
    /\ proving \in Commit /\ base \in Commit
    /\ status \in [Workers -> {"working", "landing", "landed"}]
    /\ closed \subseteq Workers
    /\ stack \in Seq(Layer)
    /\ push \in [Daemons -> [pc : {"idle", "pushed", "recorded", "ended", "landed", "stale", "red"},
                             ls : Seq(Layer), k : Nat, w : Workers \cup {0},
                             below : SUBSET {"runs", "green", "red", "ended"}]]
    /\ promotion \in [Procs -> [pc : {"idle", "read", "gated", "merging", "proving", "pushed"},
                                tip : Commit, from : Commit, base : Commit]]
    /\ lock \in Procs \cup {""}
    /\ ends \in [Workers -> Nat]
    /\ merging \in Commit
    /\ tipEnded \in Commit /\ layerEnded \subseteq Workers

Init ==
    /\ proving = <<>> /\ base = <<>>
    /\ fast = {} /\ slow = {}
    /\ status = [w \in Workers |-> "working"]
    /\ asks = <<>> /\ dones = [w \in Workers |-> 0] /\ closed = {}
    /\ unpromoted = <<>> /\ uncut = <<>> /\ promoted = None /\ red = None
    /\ cuts = {}
    /\ stack = <<>>
    /\ push = [d \in Daemons |-> IdleD]
    /\ promotion = [p \in Procs |-> IdleP]
    /\ cutting = [d \in Daemons |-> IdleC]
    /\ lock = "" /\ deaths = 0 /\ lost = 0 /\ failing = FALSE
    /\ told = {} /\ ends = [w \in Workers |-> 0]
    /\ outside = None /\ merging = None
    /\ tipEnded = None /\ layerEnded = {}

-----------------------------------------------------------------------------
(* A worker.                                                               *)

\* `factorium worker done` (AskLanding): it asks to land, after those asking.
Done(w) ==
    /\ status[w] = "working" /\ dones[w] < MaxDones
    /\ status' = [status EXCEPT ![w] = "landing"]
    /\ asks' = Append(asks, w)
    /\ dones' = [dones EXCEPT ![w] = @ + 1]
    /\ UNCHANGED <<noted, outside, merging, proving, base, fast, slow, closed, unpromoted, uncut, promoted,
                   red, cuts, stack, push, promotion, cutting, lock, deaths, lost,
                   failing, told, ends>>

\* RedLanding: the worker is told red and goes on working.
Red(w) == /\ status' = [status EXCEPT ![w] = "working"]
          /\ asks' = Drop(asks, w)

-----------------------------------------------------------------------------
(* The landing stack (App::landings), daemon d's tick over it.             *)

\* Daemon d's tick is recording a push of its stack that ended, or telling
\* its red, taken whole before any other move of the tick. A push that took
\* effect waits for a tick to record it (pc "pushed", none recorded yet:
\* App::stack_pushed), and the gates, the pushes and the other moves' steps
\* run beside the ticks, so any of them goes on meanwhile; a promotion's
\* record is one step.
Unrecorded(d) == push[d].pc = "pushed" /\ push[d].k = 1
InTick(d) == push[d].pc # "idle" /\ ~Unrecorded(d)
\* While a push of the stack runs or is recorded, the stack is let be.
StackFree(d) == ~InTick(d) /\ push[d].pc = "idle"
Settle(d) == push' = [push EXCEPT ![d] = IdleD]

Stacked(w) == \E i \in DOMAIN stack : stack[i].w = w
\* Stack::landable: from the bottom, each layer whose gate is green.
Landable == LET n == IF \E i \in DOMAIN stack : stack[i].gate # "green"
                     THEN CHOOSE i \in DOMAIN stack : stack[i].gate # "green"
                                  /\ \A j \in 1..(i - 1) : stack[j].gate = "green"
                     ELSE Len(stack) + 1
            IN Below(stack, n)
\* Unstacked (App::unstack): the layer of w and every layer above it leave.
From(w) == IF Stacked(w) THEN Below(stack, CHOOSE i \in DOMAIN stack : stack[i].w = w) ELSE stack

\* App::stack_on (StackLanding): the first asking worker not stacked yet,
\* its branch merged onto the top's merge, or onto the proving tip it
\* fetched on an empty stack; its gate asked. Whether its merge took records
\* the gate regenerates from the copy below is the merge's: a layer above
\* one that took them takes them too. One whose gate kept ending without a
\* verdict is not asked for again until its branch moves (App::stack_seen,
\* Stack::gate_ended).
Asks(i) == ~Stacked(asks[i]) /\ asks[i] \notin layerEnded
StackOn(d) ==
    /\ StackFree(d)
    /\ \E i \in DOMAIN asks : Asks(i)
    /\ LET w == asks[CHOOSE i \in DOMAIN asks : Asks(i) /\ \A j \in 1..(i - 1) : ~Asks(j)]
           on == IF stack = <<>> \/ Bug = "same_tip" THEN proving ELSE stack[Len(stack)].merged
           merged == IF w \in Range(on) THEN on ELSE Append(on, w)
       IN \E regen \in IF Regenerates THEN BOOLEAN ELSE {FALSE} :
            stack' = Append(stack, [w |-> w, on |-> on, merged |-> merged,
                                    regen |-> regen \/ (stack # <<>> /\ stack[Len(stack)].regen),
                                    gate |-> "runs", commit |-> merged])
    /\ UNCHANGED <<noted, outside, merging, proving, base, fast, slow, status, asks, dones, closed, unpromoted,
                   uncut, promoted, red, cuts, push, promotion, cutting, lock, deaths,
                   lost, failing, told, ends>>

\* App::gate (Kind::Fast) of a stacked merge, beside the ticks, and
\* App::layer_gated as a tick reads it ended: a tree green already is green
\* at once; else its gate runs, green (GreenLayer: it lands as its merge,
\* with its regenerated records amended) or red (RedLayer). Or it ends with
\* no verdict (App::layer_ended, EndedLayer), which is no red of its tree:
\* below GATE_ENDED_MAX in a row it is gated again (`lost` bounds how
\* often), and the last of them is one step here.
StackGate(d) ==
    /\ ~InTick(d)
    /\ \E i \in DOMAIN stack :
        LET l == stack[i]
            amended == IF l.regen THEN Append(l.merged, Amended) ELSE l.merged
            Ended(g, c) == stack' = [stack EXCEPT ![i].gate = g, ![i].commit = c]
        IN /\ l.gate = "runs"
           /\ \/ /\ l.merged \in fast
                 /\ Ended("green", l.merged) /\ UNCHANGED fast
              \/ /\ l.merged \notin fast
                 /\ fast' = fast \cup {amended} /\ Ended("green", amended)
              \/ /\ l.merged \notin fast
                 /\ IF Bug = "push_red" THEN Ended("green", amended) ELSE Ended("red", l.merged)
                 /\ UNCHANGED fast
    /\ UNCHANGED <<noted, outside, merging, proving, base, slow, status, asks, dones, closed, unpromoted, uncut,
                   promoted, red, cuts, push, promotion, cutting, lock, deaths, lost,
                   failing, told, ends>>

GateEnded(d) ==
    /\ GateEnds /\ ~InTick(d)
    /\ \E i \in DOMAIN stack :
        /\ stack[i].gate = "runs" /\ stack[i].merged \notin fast
        /\ stack' = [stack EXCEPT ![i].gate = "ended"]
        /\ \/ lost < MaxLost /\ lost' = lost + 1 /\ UNCHANGED layerEnded
           \/ /\ layerEnded' = IF Bug = "layer_again" THEN layerEnded ELSE layerEnded \cup {stack[i].w}
              /\ UNCHANGED lost
    /\ UNCHANGED <<tipEnded, outside, merging, proving, base, fast, slow, status, asks, dones, closed, unpromoted,
                   uncut, promoted, red, cuts, push, promotion, cutting, lock, deaths,
                   failing, told, ends>>

\* Stack::decide (Leave::NoWorkDir): a layer whose gate ended without a
\* verdict has no work dir any more, and leaves with every layer above it.
StackEnded(d) ==
    /\ StackFree(d)
    /\ \E i \in DOMAIN stack :
        /\ stack[i].gate = "ended" /\ \A j \in 1..(i - 1) : stack[j].gate # "ended"
        /\ stack' = Below(stack, i)
    /\ UNCHANGED <<noted, outside, merging, proving, base, fast, slow, status, asks, dones, closed, unpromoted, uncut,
                   promoted, red, cuts, push, promotion, cutting, lock, deaths, lost, failing, told, ends>>

\* App::push_stack: a landable layer whose worker no longer asks to land
\* leaves the stack, with those above it. Else proving is pushed to the
\* deepest landable commit, requiring the tip the bottom merged onto
\* (push_requiring). Refused, or its answer lost, the whole stack leaves
\* (every layer lands again on the new tip).
StackPush(d) ==
    LET L == Landable IN
    /\ StackFree(d) /\ L # <<>>
    /\ IF Bug # "unchecked" /\ \E i \in DOMAIN L : status[L[i].w] # "landing"
       THEN /\ stack' = From(L[CHOOSE i \in DOMAIN L : status[L[i].w] # "landing"].w)
            /\ UNCHANGED <<proving, push, lost>>
       ELSE IF proving = L[1].on \/ Bug = "no_lease"
       THEN /\ proving' = L[Len(L)].commit
            /\ \/ /\ push' = [push EXCEPT ![d] = [IdleD EXCEPT !.pc = "pushed", !.ls = L, !.k = 1]]
                  /\ UNCHANGED <<stack, lost>>
               \/ lost < MaxLost /\ lost' = lost + 1 /\ stack' = <<>> /\ UNCHANGED push
       ELSE stack' = <<>> /\ UNCHANGED <<proving, push, lost>>
    /\ UNCHANGED <<noted, outside, merging, base, fast, slow, status, asks, dones, closed, unpromoted, uncut,
                   promoted, red, cuts, promotion, cutting, lock, deaths, failing, told, ends>>

\* The layer of the push being recorded, and the commit it lands as: the
\* pushed commit for the deepest, its merge for each below.
At(d) == push[d].ls[push[d].k]
AsCommit(d) == IF push[d].k = Len(push[d].ls) THEN At(d).commit ELSE At(d).merged
\* The next layer of the push, or, all recorded, the stack's record.
NextLayer(d) == push' = [push EXCEPT ![d] = IF push[d].k < Len(push[d].ls)
                                            THEN [push[d] EXCEPT !.pc = "pushed", !.k = push[d].k + 1]
                                            ELSE [push[d] EXCEPT !.pc = "landed"]]

\* RecordLanding (line.landed): a commit the line holds already is landed
\* already, and is not recorded again (a daemon whose tick stopped after
\* recording it lands it again).
Landed(c) == c \in Range(unpromoted) \/ c \in Range(uncut) \/ c = promoted
LandRecord(d) ==
    /\ push[d].pc = "pushed"
    /\ LET c == AsCommit(d) IN
       IF Bug = "landed_refused" /\ c \in Range(unpromoted)
       THEN failing' = TRUE /\ Settle(d) /\ UNCHANGED unpromoted
       ELSE /\ unpromoted' = IF Landed(c) THEN unpromoted ELSE Append(unpromoted, c)
            /\ push' = [push EXCEPT ![d].pc = "recorded"] /\ UNCHANGED failing
    /\ UNCHANGED <<noted, outside, merging, proving, base, fast, slow, status, asks, dones, closed, uncut,
                   promoted, red, cuts, stack, promotion, cutting, lock, deaths, lost, told, ends>>

\* App::end_worker (life.rs `finish`): the worker recorded landed
\* (GreenLanding), then its issue closed (CloseIssue): one step, or two
\* (EndSplit) between which the daemon may die.
LandEnd(d) ==
    LET w == At(d).w IN
    /\ push[d].pc = "recorded"
    /\ IF status[w] = "landed" /\ Bug # "unchecked"
       \* App::stack_landed lets be a worker that ended landed already (a try
       \* whose record failed after): the tick's sweep closes its issue.
       THEN NextLayer(d) /\ UNCHANGED <<status, asks, closed, failing, ends>>
       ELSE /\ ends' = [ends EXCEPT ![w] = @ + 1]
            /\ status' = [status EXCEPT ![w] = "landed"]
            /\ asks' = Drop(asks, w)
            /\ IF EndSplit THEN push' = [push EXCEPT ![d].pc = "ended"] /\ UNCHANGED closed
               ELSE closed' = closed \cup {w} /\ NextLayer(d)
            /\ UNCHANGED failing
    /\ UNCHANGED <<noted, outside, merging, proving, base, fast, slow, dones, unpromoted, uncut, promoted,
                   red, cuts, stack, promotion, cutting, lock, deaths, lost, told>>

LandClose(d) ==
    /\ push[d].pc = "ended"
    /\ closed' = closed \cup {At(d).w}
    /\ NextLayer(d)
    /\ UNCHANGED <<noted, outside, merging, proving, base, fast, slow, status, asks, dones, unpromoted, uncut,
                   promoted, red, cuts, stack, promotion, cutting, lock, deaths, lost,
                   failing, told, ends>>

\* LandStack (stack.landed): the pushed layers leave the stack; only what
\* is landable lands, else it is refused. Layers left merged onto a commit
\* that is not the one pushed (it amended regenerated records) are next.
StackLanded(d) ==
    LET ls == push[d].ls
        top == ls[Len(ls)]
        n == CHOOSE i \in DOMAIN stack : stack[i].w = top.w
        rest == SubSeq(stack, n + 1, Len(stack))
    IN
    /\ push[d].pc = "landed"
    /\ IF \E i \in DOMAIN Landable : Landable[i].w = top.w
       THEN /\ stack' = rest
            /\ push' = [push EXCEPT ![d] = IF rest # <<>> /\ rest[1].on # top.commit
                                           THEN [IdleD EXCEPT !.pc = "stale", !.w = rest[1].w] ELSE IdleD]
            /\ UNCHANGED failing
       ELSE failing' = TRUE /\ Settle(d) /\ UNCHANGED stack
    /\ UNCHANGED <<noted, outside, merging, proving, base, fast, slow, status, asks, dones, closed, unpromoted, uncut,
                   promoted, red, cuts, promotion, cutting, lock, deaths, lost, told, ends>>

\* Unstacked: the layers on the unamended merge leave, to stack again.
StackStale(d) ==
    /\ push[d].pc = "stale"
    /\ stack' = From(push[d].w)
    /\ Settle(d)
    /\ UNCHANGED <<noted, outside, merging, proving, base, fast, slow, status, asks, dones, closed, unpromoted, uncut,
                   promoted, red, cuts, promotion, cutting, lock, deaths, lost, failing, told, ends>>

\* App::land_stack (Stack::red): the first layer not green, if its gate is
\* red, leaves with every layer above it (Unstacked); then its worker is
\* told (TellRed).
StackRed(d) ==
    /\ StackFree(d)
    /\ \E i \in DOMAIN stack :
        /\ stack[i].gate = "red"
        /\ Bug = "red_early" \/ i = Len(Landable) + 1
        /\ stack' = Below(stack, i)
        /\ push' = [push EXCEPT ![d] = [IdleD EXCEPT !.pc = "red", !.w = stack[i].w,
                                         !.below = {stack[j].gate : j \in 1..(i - 1)}]]
    /\ UNCHANGED <<noted, outside, merging, proving, base, fast, slow, status, asks, dones, closed, unpromoted, uncut,
                   promoted, red, cuts, promotion, cutting, lock, deaths, lost, failing, told, ends>>

\* RedLanding, of a worker that still asks to land.
TellRed(d) ==
    LET w == push[d].w IN
    /\ push[d].pc = "red"
    /\ IF status[w] = "landing" /\ Bug # "red_untold"
       THEN Red(w) /\ told' = told \cup {push[d].below}
       ELSE UNCHANGED <<status, asks, told>>
    /\ Settle(d)
    /\ UNCHANGED <<noted, outside, merging, proving, base, fast, slow, dones, closed, unpromoted, uncut, promoted,
                   red, cuts, stack, promotion, cutting, lock, deaths, lost, failing, ends>>

\* App::close_landed: a tick closes an open issue whose worker ended
\* landed, so a daemon that died between GreenLanding and CloseIssue leaves
\* it closed by the next tick.
LandSweep(d) ==
    /\ ~InTick(d) /\ Bug # "unswept"
    /\ \E w \in Workers :
        /\ status[w] = "landed" /\ w \notin closed
        /\ closed' = closed \cup {w}
    /\ UNCHANGED <<noted, outside, merging, proving, base, fast, slow, status, asks, dones, unpromoted, uncut,
                   promoted, red, cuts, stack, push, promotion, cutting, lock, deaths,
                   lost, failing, told, ends>>

\* App::clear_reached_red (line.clear_red, RedCleared): a red proving tip
\* already reached by the base without the base ahead of proving clears,
\* and so does one whose gate ended without a verdict, with no red.
ClearRed(d) ==
    /\ ~InTick(d)
    /\ LET tip == IF red # None THEN red ELSE tipEnded
       IN tip # None /\ Ancestor(tip, base) /\ Ancestor(base, proving)
    /\ red' = None /\ tipEnded' = None
    /\ UNCHANGED <<layerEnded, outside, merging, proving, base, fast, slow, status, asks, dones, closed,
                   unpromoted, uncut, promoted, cuts, stack, push, promotion, cutting, lock,
                   deaths, lost, failing, told, ends>>

-----------------------------------------------------------------------------
(* A promotion (App::promote_tip), the daemon's or `factorium promote`'s.  *)

Prom(p, f, v) == promotion' = [promotion EXCEPT ![p][f] = v]
\* The promotion ends, and its lock is released.
Release(p) == /\ promotion' = [promotion EXCEPT ![p] = IdleP]
              /\ lock' = IF lock = p THEN "" ELSE lock
\* A refused command: the daemon's tick fails; `factorium promote` answers the refusal.
Refused(p) == IF p = CLI THEN UNCHANGED failing ELSE failing' = TRUE

\* What a promotion's steps leave as it was.
PromKeeps == UNCHANGED <<layerEnded, outside, merging, status, asks, dones, closed, stack, push, cutting, told, ends>>

\* A moved base or proving ahead of base is due with no landing. A push
\* whose answer was lost stays due even if the refs are already level.
\* A worker already on proving and still asking to land is a local push
\* awaiting its record, including when its answer was lost.
Pending == \E w \in Range(asks) : w \in Range(proving) /\ w \notin Range(base)
OutsideDue == (proving # base \/ (merging # None /\ Ancestor(merging, proving))) /\ ~Pending

PromRead(p) ==
    /\ p \in Daemons => ~InTick(p)
    /\ promotion[p].pc = "idle"
    /\ unpromoted # <<>> \/ (OutsideDue /\ Bug # "outside_alone")
    /\ p # CLI => red # proving /\ tipEnded # proving
    /\ lock = "" \/ Bug = "no_lock"
    /\ lock' = p
    /\ promotion' = [promotion EXCEPT ![p] = [pc |-> "read", tip |-> proving, from |-> proving, base |-> base]]
    /\ PromKeeps
    /\ UNCHANGED <<proving, base, fast, slow, unpromoted, uncut, promoted, red, tipEnded, cuts,
                   deaths, lost, failing>>

\* The red of the proving tip it read, recorded (line.promote,
\* PromotionRed), and the promotion ends: it stays red until proving moves.
\* Only level refs with no landing or outstanding push are refused.
PromRed(p) == /\ Release(p)
              /\ IF unpromoted = <<>> /\ promotion[p].base = promotion[p].from /\ merging = None
                 THEN Refused(p) /\ UNCHANGED <<red, tipEnded>>
                 ELSE red' = promotion[p].from /\ tipEnded' = None /\ UNCHANGED failing

\* BaseMerge::onto (workdir.rs): a base that is not an ancestor of the tip moved outside
\* factorium, and is merged onto it in the promotion's work dir; one that
\* conflicts is red.
PromMerge(p) ==
    LET r == promotion[p] IN
    /\ r.pc = "read" /\ r.tip = r.from /\ ~Ancestor(r.base, r.tip)
    /\ (p \in Daemons => ~InTick(p))
    /\ \/ /\ Prom(p, "tip", Merge(r.tip, r.base))
          /\ UNCHANGED <<lock, red, tipEnded, failing>>
       \/ PromRed(p)
    /\ PromKeeps
    /\ UNCHANGED <<proving, base, fast, slow, unpromoted, uncut, promoted, cuts, deaths, lost>>

\* App::gate on the tip, or on the base merged onto it: the slow steps
\* (Kind::Slow), the fast gate first without a landing; red, PromRed. Or it
\* ends without a verdict (Record::GateEnded, NoteGateEnded), as a fast one
\* does (GateEnded): the promotion ends, no red of its tip, and the tip it
\* read is the daemon's to gate again below GATE_ENDED_MAX in a row, and
\* past it `factorium promote`'s alone (Line::on_tip).
PromGate(p) ==
    LET r == promotion[p]
        full == r.tip # r.from \/ r.tip \notin Range(unpromoted)
    IN
    /\ r.pc = "read" /\ (p \in Daemons => ~InTick(p))
    /\ Ancestor(r.base, r.tip)
    /\ \/ /\ r.tip \in slow
          /\ Prom(p, "pc", "gated") /\ UNCHANGED <<slow, fast, red, tipEnded, lock, lost, failing>>
       \/ /\ r.tip \notin slow
          /\ slow' = slow \cup {r.tip}
          /\ fast' = IF full /\ Bug # "merge_ungated" THEN fast \cup {r.tip} ELSE fast
          /\ Prom(p, "pc", "gated") /\ UNCHANGED <<red, tipEnded, lock, lost, failing>>
       \/ /\ r.tip \notin slow
          /\ IF Bug = "promote_red" THEN Prom(p, "pc", "gated") /\ UNCHANGED <<red, tipEnded, lock, failing>>
             ELSE PromRed(p)
          /\ UNCHANGED <<slow, fast, lost>>
       \/ /\ GateEnds /\ r.tip \notin slow
          /\ \/ /\ lost < MaxLost /\ lost' = lost + 1
                \* A run on another tip counts from the first (line::GateEnded::record).
                /\ tipEnded' = IF tipEnded = r.from THEN tipEnded ELSE None
             \/ /\ tipEnded' = IF Bug = "ended_again" THEN tipEnded ELSE r.from
                /\ UNCHANGED lost
          /\ Release(p) /\ UNCHANGED <<slow, fast, red, failing>>
    /\ PromKeeps
    /\ UNCHANGED <<proving, base, unpromoted, uncut, promoted, cuts, deaths>>

\* Record a merge or outside tip before pushing so a lost answer cannot
\* lose its cut. Only a merge needs a push to proving.
PromMerging(p) ==
    LET r == promotion[p] IN
    /\ r.pc = "gated" /\ (r.tip # r.from \/ r.tip \notin Range(unpromoted))
    /\ merging' = IF Bug = "merge_unrecorded" THEN merging ELSE r.tip
    /\ Prom(p, "pc", IF r.tip = r.from THEN "proving" ELSE "merging")
    /\ UNCHANGED <<noted, outside, status, asks, dones, closed, stack, push, cutting, told, ends>>
    /\ UNCHANGED <<proving, base, fast, slow, unpromoted, uncut, promoted, red, cuts, lock,
                   deaths, lost, failing>>

\* Then proving pushed to the merge, requiring the tip it merged onto
\* (push_requiring).
PromProving(p) ==
    LET r == promotion[p] IN
    /\ r.pc = "merging"
    /\ IF proving = r.from
       THEN /\ proving' = r.tip
            /\ \/ Prom(p, "pc", "proving") /\ UNCHANGED <<lock, lost>>
               \/ lost < MaxLost /\ lost' = lost + 1 /\ Release(p)
       ELSE Release(p) /\ UNCHANGED <<proving, lost>>
    /\ PromKeeps
    /\ UNCHANGED <<base, fast, slow, unpromoted, uncut, promoted, red, tipEnded, cuts, deaths, failing>>

\* push_requiring(tip, base, base read): the base it read is an ancestor
\* of the tip (PromGate), so the base moves only by fast-forward.
PromPush(p) ==
    LET r == promotion[p] IN
    /\ \/ r.pc = "gated" /\ r.tip = r.from /\ r.tip \in Range(unpromoted)
       \/ r.pc = "proving"
    /\ IF base = r.base \/ Bug = "no_base_lease"
       THEN /\ base' = r.tip
            /\ \/ Prom(p, "pc", "pushed") /\ UNCHANGED <<lock, lost>>
               \/ lost < MaxLost /\ lost' = lost + 1 /\ Release(p)
            /\ UNCHANGED <<red, failing>>
       ELSE Release(p) /\ UNCHANGED <<base, red, lost, failing>>
    /\ PromKeeps
    /\ UNCHANGED <<proving, fast, slow, unpromoted, uncut, promoted, tipEnded, cuts, deaths>>

\* line.promote (Promoted): every landing up to the tip is promoted with
\* it (a merge of a base moved outside the line does not hold: up to the
\* tip it was merged onto). A tip that promotes no landing owes its own
\* cut. Landings above it wait for the next promotion.
PromRecord(p) ==
    LET r == promotion[p]
        Pos(c) == CHOOSE i \in DOMAIN unpromoted : unpromoted[i] = c
        n == IF r.tip \in Range(unpromoted) THEN Pos(r.tip)
             ELSE IF r.from \in Range(unpromoted) THEN Pos(r.from)
             ELSE Cardinality({c \in Range(unpromoted) : Ancestor(c, r.tip)})
    IN
    /\ r.pc = "pushed"
    /\ Release(p)
    /\ IF unpromoted = <<>> /\ r.tip = r.base /\ r.tip = r.from /\ merging = None
       THEN Refused(p) /\ UNCHANGED <<unpromoted, uncut, promoted, red, tipEnded, merging>>
       ELSE /\ uncut' = uncut \o SubSeq(unpromoted, 1, n) \o (IF n = 0 THEN <<r.tip>> ELSE <<>>)
            /\ unpromoted' = SubSeq(unpromoted, n + 1, Len(unpromoted))
            /\ promoted' = r.tip /\ red' = None /\ tipEnded' = None /\ merging' = None
            /\ UNCHANGED failing
    /\ UNCHANGED <<layerEnded, outside, status, asks, dones, closed, stack, push, cutting, told, ends>>
    /\ UNCHANGED <<proving, base, fast, slow, cuts, deaths, lost>>

-----------------------------------------------------------------------------
(* A cut (App::cut_base), daemon d's: a version of the base tip it fetched *)

CutRead(d) ==
    /\ ~InTick(d) /\ cutting[d].pc = "idle" /\ uncut # <<>>
    /\ cutting' = [cutting EXCEPT ![d] = [pc |-> "read",
                    commit |-> IF Bug = "cut_proving" THEN proving ELSE base]]
    /\ UNCHANGED <<noted, outside, merging, proving, base, fast, slow, status, asks, dones, closed, unpromoted,
                   uncut, promoted, red, cuts, stack, push, promotion, lock, deaths, lost,
                   failing, told, ends>>

\* Its steps, the tag and the install, in one heavy turn beside the ticks;
\* recorded once (line.cut, CutMade): the promotions up to the base it read
\* are cut, one made while it ran is owed its own. A base another cut tagged
\* a version on, or past, takes no steps: that version is installed and
\* recorded the same way. A cut that declares a release made elsewhere
\* waits for it after its steps, off the heavy queue, still beside the
\* ticks: no step of this model's reads that wait. A version another host
\* tagged, its formula not there yet, or whose release the cut waited for
\* past its limit, its tag on origin, is left to it (line.leave, CutLeft): nothing is cut, what was
\* owed still is, and a tick tries again. `lost` bounds how often, as
\* doctor's finding past the formula bound does.
CutLeave(d) ==
    /\ cutting[d].pc = "read" /\ ~InTick(d)
    /\ lost < MaxLost /\ lost' = lost + 1
    /\ cutting' = [cutting EXCEPT ![d] = IdleC]
    /\ uncut' = IF Bug = "left_cut" THEN <<>> ELSE uncut
    /\ UNCHANGED <<noted, outside, merging, proving, base, fast, slow, status, asks, dones, closed, unpromoted,
                   promoted, red, cuts, stack, push, promotion, lock, deaths, failing, told, ends>>

CutMake(d) ==
    /\ cutting[d].pc = "read" /\ ~InTick(d)
    /\ cutting' = [cutting EXCEPT ![d] = IdleC]
    /\ IF uncut = <<>> THEN failing' = TRUE /\ UNCHANGED <<cuts, uncut>>
       ELSE /\ cuts' = cuts \cup {cutting[d].commit}
            /\ uncut' = IF Bug = "cut_clears" THEN <<>>
                         ELSE SelectSeq(uncut, LAMBDA x : ~Ancestor(x, cutting[d].commit))
            /\ UNCHANGED failing
    /\ UNCHANGED <<noted, outside, merging, proving, base, fast, slow, status, asks, dones, closed, unpromoted,
                   promoted, red, stack, push, promotion, lock, deaths, lost, told, ends>>

-----------------------------------------------------------------------------
(* Outside factorium.                                                      *)

\* Someone pushes a commit onto either branch by hand.
MoveOutside ==
    /\ Outside /\ outside = None
    /\ \/ base' = Append(base, Out) /\ outside' = base' /\ UNCHANGED proving
       \* A checkout with no local landing awaiting promotion or its end.
       \/ /\ proving = base /\ unpromoted = <<>>
          /\ ~(\E w \in Range(asks) : w \in Range(proving))
          /\ proving' = Append(proving, Ahead) /\ outside' = proving' /\ UNCHANGED base
    /\ UNCHANGED <<fast, slow, status, asks, dones, closed, unpromoted, uncut,
                   promoted, red, cuts, stack, push, promotion, cutting, lock, deaths,
                   lost, failing, told, ends, merging, noted>>

-----------------------------------------------------------------------------
(* Faults.                                                                 *)

\* A process dies: what it had in flight is gone; the lock it held is
\* released with it (a file lock). A daemon is started again, and lets the
\* stacks go (App::clear_stacks): their gates ran in the process it replaces.
\* But a stack whose gates not ended all still wait in the heavy queue,
\* where this pid queued them (a swap the daemon drained for: the process
\* exec'd keeps its pid), goes on as it stands. Here a gate not ended
\* waits or runs alike (`runs`), so a restart with one may keep its stack,
\* or let it go. So does a cut that waits for its release: its wait runs on
\* through that exec, and the next process's first tick takes it over
\* (App::rejoin_releases). A cut read waits or runs its steps alike here,
\* so a restart may keep it, or let it go.
Kept(l) == l.gate = "runs"
Die(p) ==
    /\ deaths < MaxDeaths /\ deaths' = deaths + 1
    /\ IF p \in Daemons
       THEN /\ push' = [push EXCEPT ![p] = IdleD]
            /\ cutting' \in {cutting, [cutting EXCEPT ![p] = IdleC]}
            /\ \/ stack' = <<>>
               \/ \E i \in DOMAIN stack : Kept(stack[i]) /\ UNCHANGED stack
       ELSE UNCHANGED <<push, cutting, stack>>
    /\ promotion' = [promotion EXCEPT ![p] = IdleP]
    /\ lock' = IF lock = p THEN "" ELSE lock
    /\ UNCHANGED <<noted, outside, merging, proving, base, fast, slow, status, asks, dones, closed, unpromoted,
                   uncut, promoted, red, cuts, lost, failing, told, ends>>

\* Daemon d's tick stops on a store write the disk refuses, in the middle of
\* its push's records or its red: a push is kept, for the next tick to
\* record again from its first layer (App::stack_pushed); a red is
\* dropped, and the next tick goes on from the stack.
Fail(d) ==
    /\ deaths < MaxDeaths /\ deaths' = deaths + 1
    /\ InTick(d)
    /\ push' = [push EXCEPT ![d] = IF push[d].pc \in {"pushed", "recorded", "ended", "landed"}
                                    THEN [push[d] EXCEPT !.pc = "pushed", !.k = 1]
                                    ELSE IdleD]
    /\ UNCHANGED <<noted, outside, merging, proving, base, fast, slow, status, asks, dones, closed, unpromoted,
                   uncut, promoted, red, cuts, stack, promotion, cutting, lock, lost,
                   failing, told, ends>>

-----------------------------------------------------------------------------

\* What a daemon does next, as its tick goes on.
Daemon(d) ==
    \/ StackOn(d) \/ StackGate(d) \/ GateEnded(d) \/ StackEnded(d) \/ StackPush(d) \/ LandRecord(d) \/ LandEnd(d)
    \/ LandClose(d) \/ StackLanded(d) \/ StackStale(d) \/ StackRed(d) \/ TellRed(d)
    \/ LandSweep(d) \/ ClearRed(d)
    \/ PromRead(d) \/ PromMerge(d) \/ PromGate(d) \/ PromMerging(d) \/ PromProving(d) \/ PromPush(d) \/ PromRecord(d)
    \/ CutRead(d) \/ CutMake(d) \/ CutLeave(d)

\* `factorium promote`, once someone runs it: its steps to the end.
Promoting(p) == PromMerge(p) \/ PromGate(p) \/ PromMerging(p) \/ PromProving(p) \/ PromPush(p) \/ PromRecord(p)

Next ==
    \/ \E w \in Workers : Done(w)
    \/ \E d \in Daemons : Daemon(d) \/ Fail(d)
    \/ PromRead(CLI) \/ Promoting(CLI)
    \/ MoveOutside
    \/ \E p \in Procs : Die(p)

\* Each daemon ticks on; a promotion run by hand runs to its end.
Fairness == /\ \A d \in Daemons : WF_vars(Daemon(d))
            /\ WF_vars(Promoting(CLI))

Spec == Init /\ [][Next]_vars /\ Fairness

\* With two interchangeable workers, call the first to ask worker 1.
\* The counts never decrease, so every order after the first Done remains.
\* Fairness concerns the daemon and CLI only, and Done is neither's step.
FirstWorker == dones[2] = 0 \/ dones[1] > 0

\* LineEnded.cfg and LineRun.cfg: a lost push answer, a gate run again or a
\* death (including a failed tick) anywhere, one fault per run.
OneFault == deaths + lost <= 1

\* LineOutside.cfg: as OneFault, and a gate that kept ending without a
\* verdict is the run's fault too, as long as the line holds it.
OneFaultOrEnd ==
    deaths + lost + Cardinality(layerEnded) + (IF tipEnded = None THEN 0 ELSE 1) <= 1

-----------------------------------------------------------------------------
(* The properties, in ADR 0012's and ADR 0019's words.                     *)

OnProving(w) == w \in Range(proving)

\* Each commit factorium pushed to proving is covered by a fast gate.
\* An outside push to proving gets that gate at promotion instead.
ProvingOnlyGated ==
    \A n \in 1..Len(proving) :
        proving[n] = Ahead \/ \E g \in fast : IsPrefix(SubSeq(proving, 1, n), g) /\ IsPrefix(g, proving)

\* Only an outside push to the base can bypass the gates.
BaseBehindProving ==
    (base = outside /\ Out \in Range(base)) \/
    (Ancestor(base, proving) /\ (base = <<>> \/ (base \in slow /\ base \in fast)))

\* The outside commit stays on the branch it was pushed to (ADR 0034).
OutsideKept == outside # None => Ancestor(outside, IF Ahead \in Range(outside) THEN proving ELSE base)

\* An issue closed by a landing has its branch's commits on proving; and
\* one whose push took effect is not sent back to work told red (the lost
\* answer: the daemon lands it again, merged already, green already).
ClosedOnProving == \A w \in Workers : w \in closed => OnProving(w)
PushedNotRed == \A w \in Workers : OnProving(w) => status[w] # "working"
ClosedIsLanded == ClosedOnProving /\ PushedNotRed

\* A worker told red had every gate below its layer green.
RedAfterGreenBelow == \A b \in told : b \subseteq {"green"}

\* No worker lands twice: the code ends each worker landed at most once.
LandsOnce == \A w \in Workers : ends[w] <= 1

\* At most one push, one promotion and one cut per checkout in flight.
OneAtATime ==
    /\ Cardinality({d \in Daemons : push[d].pc # "idle"}) <= 1
    /\ Cardinality({p \in Procs : promotion[p].pc # "idle"}) <= 1
    /\ Cardinality({d \in Daemons : cutting[d].pc # "idle"}) <= 1

\* A cut's version is a base commit.
CutFromBase == \A c \in cuts : Ancestor(c, base)

\* Off the path, what the line owes is done, or is a finding: a landing
\* waiting is gated (landed or told red), or its gate kept ending without a
\* verdict, or the tick fails; the oldest unpromoted landing is promoted, or
\* its tip is red or its gate kept ending so, or the tick fails.
\* (Within the bounds: the daemon's promotion is due once the bound less
\* the hold bound passed, and its gate then goes ahead in the heavy queue,
\* which models/HeavyQueue.tla checks starts it within the hold bound;
\* doctor's findings are those of a move past its bound.)
LandingMoves == \A w \in Workers : (w \in Range(asks)) ~> (w \notin Range(asks) \/ w \in layerEnded \/ failing)
Stopped == red # None \/ tipEnded # None \/ failing
PromotionMoves == (unpromoted # <<>>) ~> (unpromoted = <<>> \/ Stopped)

\* A branch whose push took effect has its issue closed.
LandedCloses == \A w \in Workers : OnProving(w) ~> (w \in closed)

\* A branch the base holds is in a cut, or the proving tip is red or its
\* gate kept ending without a verdict, or the tick fails (findings, as for
\* PromotionMoves): a promotion made while a cut ran is cut by a later one.
PromotedCut == \A w \in Workers :
    (w \in Range(base)) ~> ((\E c \in cuts : w \in Range(c)) \/ Stopped)

\* An outside move of either branch is in a cut, or the proving tip is red, or
\* the tick fails, whether or not anything landed since (ADR 0034), and
\* whether or not the promotion that merged it pushed proving and not the
\* base (an answer lost, a process dead).
OutsideCut == (outside # None) ~> ((\E c \in cuts : Ancestor(outside, c)) \/ Stopped)

\* The broken variants, each of the code as it could break, and the
\* property it breaks (`./models/line.sh broken`).
BrokenVariants == [
    push_red       |-> "ProvingOnlyGated",   \* a red fast gate is recorded green
    same_tip       |-> "ClosedOnProving",    \* each landing merged onto the proving tip, not the stack's top
    red_early      |-> "RedAfterGreenBelow", \* a red is told while a gate below it runs
    unchecked      |-> "LandsOnce",          \* a landable layer whose worker landed already is pushed again, and its end recorded again
    no_lease       |-> "ClosedOnProving",    \* a push requires no tip (two daemons)
    promote_red    |-> "BaseBehindProving",  \* a red slow gate still promotes
    no_lock        |-> "OneAtATime",         \* a second promotion beside the running one
    cut_proving    |-> "CutFromBase",        \* a cut of the proving tip
    landed_refused |-> "LandedCloses",       \* line.landed refuses a commit landed already
    red_untold     |-> "LandingMoves",       \* a red layer leaves the stack untold: gated again
    unswept        |-> "LandedCloses",       \* no tick closes an issue its landed worker holds
    cut_clears     |-> "PromotedCut",        \* a cut records every promotion cut, one made while it ran too
    left_cut       |-> "PromotedCut",        \* a version left to another host counts as cut
    no_base_lease  |-> "OutsideKept",        \* the base pushed requiring no tip: a move outside is lost
    merge_ungated  |-> "ProvingOnlyGated",   \* a base merged onto the tip is pushed to proving, its fast gate unrecorded
    outside_alone  |-> "OutsideCut",         \* an outside move is promoted only once something lands
    merge_unrecorded |-> "OutsideCut",       \* a lost push answer loses the cut of an outside tip or merge
    layer_again    |-> "LandingMoves",       \* a fast gate that keeps ending without a verdict is run again for ever
    ended_again    |-> "PromotionMoves"      \* so is a slow one
]
=============================================================================
