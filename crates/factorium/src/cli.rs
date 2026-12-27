//! The command line: what the binary parses, which is its manual
//! (docs/adr/0026), assembled by agent-help from the doc comments here ([`manual`]), and the one [`App`] call each command makes, with the readings of
//! its arguments. A new command or flag lands here and in the module behind
//! its call; how the process runs is `main.rs`'s (docs/adr/0002).

use std::io::Read;
use std::path::PathBuf;

use clap::{CommandFactory, Parser, Subcommand};
use factorium::host::shell::{GRACE, MERGED_ONTO, TAIL_LINES};
use factorium::host::{READ_WAIT, TITLE_MAX};
use factorium::{Answer, Apart, App, Caller, Distinct, Filing, OUTPUTS_KEPT, Part, Refusal, Session, Share};
use factorium_domain::daemon::{CHECK_LIMIT_S, RECHECK_S, SAID_LINES};
use factorium_domain::declared::{self, FITS, Gate};
use factorium_domain::heavy::GIVEN_BACK_SHOWN;
use factorium_domain::issue::{Blocker, Edit, IssueRef, RoleEdit, Until, Wait};
use factorium_domain::line::NO_ROOM;
use factorium_domain::memguard::KILL_SHOWN;
use factorium_domain::notice::Briefing;
use factorium_domain::settings::{Setting, Text, Time};
use factorium_domain::when::{self, Since};
use factum::Uuid;

/// Who runs a command, its group in the manual: the person who owns the
/// host runs every command but `worker`, `watch` and the hook's `guard`;
/// a worker runs `issue show`, `issue list`, `checkout list`, `spent`,
/// `doctor`, `workers`, `changes` and `settings [<name>]` too, as `worker --help` says.
const OWNER: &str = "Run by the owner";

/// The manual: clap's command tree, each command's text read from its doc
/// comment as written, a group's (`issue`) ended by its [`commands`]; and
/// [`FactoriumToml`], its defaults the declaration's own, and [`BackendCalls`].
pub fn manual() -> agent_help::Help {
    let cli = Cli::command();
    let name = cli.get_name().to_owned();
    let groups = cli.get_subcommands().map(|c| c.get_name().to_owned()).collect::<Vec<_>>();
    let cli = groups.iter().fold(cli, |cli, group| cli.mut_subcommand(group, |c| commands(c, &name)));
    let gate = Gate::default();
    agent_help::Help::new(cli)
        .topic::<FactoriumToml>()
        .topic::<BackendCalls>()
        .constant("SCREEN_WAIT_S", READ_WAIT.as_secs())
        .constant("TITLE_MAX", TITLE_MAX)
        .constant("FAST", &gate.fast)
        .constant("FAST_LIMIT", gate.fast_limit)
        .constant("SLOW_LIMIT", gate.slow_limit)
        .constant("EVERY", declared::every())
        .constant("FITS", FITS.map(|f| format!("`{}`", f.name)).join(", "))
        .constant("HOLD_BOUND", Setting::Time(Time::HoldBound).default())
        .constant("GIVEN_BACK_MIN", GIVEN_BACK_SHOWN / 60_000)
        .constant("KILL_MIN", KILL_SHOWN / 60_000)
        .constant("TAIL_LINES", TAIL_LINES)
        .constant("GRACE_S", GRACE.as_secs())
        .constant("MERGED_ONTO", MERGED_ONTO)
        .constant("OUTPUTS_KEPT", OUTPUTS_KEPT)
        .constant("CHECK_LIMIT_S", CHECK_LIMIT_S)
        .constant("RECHECK_S", RECHECK_S)
        .constant("SAID_LINES", SAID_LINES)
        .constant("NO_ROOM", NO_ROOM)
        .constant("BRIEF_INPUT", Briefing::INPUT_BYTES)
        .constant("BRIEF_TEXT", Briefing::TEXT_BYTES)
        .constant("BRIEF_ITEMS", Briefing::ITEMS)
        .constant("BRIEF_ID", Briefing::ID_BYTES)
        .constant("TEXT_SETTINGS", Text::all().map(|t| format!("`{}`", t.name())).collect::<Vec<_>>().join(", "))
        .constant("SETTINGS", settings())
}

/// Every setting, a line each: its name, default and unit, and what it does.
fn settings() -> String {
    let numbers = Setting::all().map(|s| (s.name(), format!("{} {}", s.default(), s.unit().name()), s.what()));
    let texts = Text::all().map(|t| {
        let default = t.default().map_or("unset".into(), |d| format!("`{d}`"));
        (t.name(), format!("text, {default}"), t.what())
    });
    let lines = numbers.chain(texts).map(|(name, default, what)| format!("- `{name}` ({default}): {what}"));
    lines.collect::<Vec<_>>().join("\n")
}

/// What `factorium help <of>` answers: a command's help, a topic, or, none named, the index.
/// A name that is neither is told the topics first: they are few, the commands many.
pub fn help(of: &[String]) -> Result<String, Refusal> {
    let (manual, of) = (manual(), of.iter().map(String::as_str).collect::<Vec<_>>());
    let no_help = |why: String| Refusal::new("no_help", format!("{why}; to search it all: `factorium help all`"));
    manual.command_help(&of).or_else(|no_command| match of[..] {
        [topic] => manual.topic_help(topic).map_err(|e| no_help(format!("{e}; {no_command}"))),
        _ => Err(no_help(no_command.to_string())),
    })
}

#[doc = include_str!("factorium-toml.md")]
#[derive(agent_help::Topic)]
#[topic(name = "factorium-toml")]
struct FactoriumToml;

#[doc = include_str!("backend.md")]
#[derive(agent_help::Topic)]
#[topic(name = "backend")]
struct BackendCalls;

/// `command`, under `parent`, with each group in it, itself among them,
/// its text ended by a `## Commands` list of its visible subcommands, each
/// with its summary, the line the top level's index gives it: agent-help
/// lists only the top level's, so `issue --help` would name none of its own.
fn commands(command: clap::Command, parent: &str) -> clap::Command {
    let title = format!("{parent} {}", command.get_name());
    let subs = command.get_subcommands().map(|c| c.get_name().to_owned()).collect::<Vec<_>>();
    let mut list = String::new();
    for sub in command.get_subcommands().filter(|c| !c.is_hide_set()) {
        let about = sub.get_about().or(sub.get_long_about()).map(|a| a.to_string()).unwrap_or_default();
        let summary = about.lines().next().unwrap_or_default().trim().to_owned();
        list.push_str(&format!("- `{title} {}`: {summary}\n", sub.get_name()));
    }
    let mut command = subs.iter().fold(command, |c, sub| c.mut_subcommand(sub, |s| commands(s, &title)));
    if !list.is_empty() {
        let text = command.get_long_about().or(command.get_about()).map(|a| a.to_string()).unwrap_or_default();
        command = command.long_about(format!("{}\n\n## Commands\n\n{list}", text.trim_end()));
    }
    command
}

/// Runs AI coding agents on one machine while nobody watches: issues from a local tracker go to workers in their own worktrees, green work lands on a proving branch, the proving branch is promoted to the base, versions are cut, and a resident watch deals with what goes wrong.
///
/// Read a command's `--help` before its first run; to search the whole manual, `factorium help all`. An answer is one JSON value on stdout, exit 0. A refusal is `{"error": {"code": "…", "message": "…"}}`, also on stdout, exit 1: `code` is the word the help names (`no_issue`), and `message` says in words what to do, with whatever it lists (the issues of a `maybe_duplicate`) in that text, in no field of its own, in lines the command's help gives the form of (`issue add --help`). A command line that does not parse is told on stderr, exit 2. stderr may also hold a line of warning (no daemon runs) beside a good answer, so parse stdout alone. Otherwise: `worker exclusive`, `heavy run` and `issue wait` exit with the `code` they answer, `changes --follow` prints an object a line, and help is Markdown.
///
/// What a gate or idle run left in `/private/tmp` (`/tmp` off macOS), how it is charged to a checkout and how to tell whose an entry is: `factorium doctor --help`.
#[derive(Parser)]
#[command(name = "factorium", version, verbatim_doc_comment, disable_help_subcommand = true)]
pub struct Cli {
    #[command(flatten)]
    pub db: agent_help::Db,
    #[command(subcommand)]
    pub command: Top,
}

#[derive(Subcommand)]
pub enum Top {
    /// Runs the daemon in the foreground until `factorium stop`; refused while another runs. At start it moves the kit's commands to stablehand, once, and looks for git, the backend and the programs of the commands stablehand keeps on its PATH; what is missing is a finding. As it starts and each hour, beside the ticks, it has stablehand read (`stablehand read <name>`) each account a start can pick: not off, its engine in stablehand's order or pinned by a checkout; one whose reading is over a day old, or that has none, is a finding (`account:<name>:unread`). An error in one checkout's landings, promotion, cut or idle work's start is a finding of that checkout (`failing:<checkout>`), and the tick goes on with the rest. A failing tick is recorded, and `tick_failures_max` of them in a row is a finding; the watch still looks when a tick fails. When a cut installs the formula it runs from, it runs the new binary in its place between ticks, as the same pid. When its database file is deleted (its data directory removed), it ends by itself between ticks, exit 0, answering `stopped` true and `why`. As a service, launchd runs it.
    ///
    /// The service's log is `daemon.log`, beside the store. A tick that did something, was slow or was its process's first is one JSON line there: what it did (`landed`, `lines`, `started`, `bumped`, …), `at` and `took_ms`, `slow`, its `steps`, each `{"step", "ms"}`, and the `longest` of them; of the step `the lines' moves`, `fetched`, each checkout's fetch, and `moves`, each part that took 100 ms or more: `collecting the fetch of web`, with the mutants issue it closes, `starting the fetches`, each move, `following the base of web`. A job's work dir is made, and gates and a cut's steps run, beside the ticks: a move's finish is the tick taking in how steps that had ended went, not their run, logged by its parts: `finishing the cut of web: its cut's record` (`finishing the landing of web: its gate's record` for a landing or a promotion), then of its work dir `…: its files' mtimes kept`, `…: its caches moved out` and `…: its work dir set aside`. Its work dir is removed beside the ticks. A worker whose work landed ends inside the tick, in the move `the landings of web`: its terminal closed, its issue closed, then its worktree, unless it holds work found nowhere else, set aside as a work dir is; a worker ended without landing goes the same way, unless its end keeps its worktree; so does the worktree of an issue the daemon closes (its mutants recorded, or the owner's word on Feishu), its work first kept on its `-abandoned` branch, while `issue close` by hand waits for the removal. Setting aside moves the tree and any previous copy of its cache into `trash` beside the store. The backend removes the tree and factorium deletes its files beside the ticks, then forgets the worker's branch. When the backend removes by path, the next job can reuse that work dir path as soon as the backend returns, even while the files in `trash` are being deleted. A tree the backend does not list, or one the rename fails for (another volume), is removed inside the tick instead, its time in that move. While less disk than `disk_floor_gib` is free, the step `reclaiming build caches` moves the build caches no running job has into `trash` the same way, each named in `work_dirs`. A removal that failed, of a work dir or a worktree, is in the tick's `work_dirs`, and what it left in `trash` is deleted again in a later tick's step `sweeping work dirs`.
    #[command(next_help_heading = OWNER, verbatim_doc_comment)]
    Run,
    /// Stops the daemon; run as the service, unloads the service, and no command loads it back until `service install`. Answers `stopped` (false, with `why`, when no daemon runs), the daemon's `pid` or, as the service, `service` and `again`, the command that loads it back; and `watch_closed`, the watch session's terminal it closed, or null.
    #[command(next_help_heading = OWNER, verbatim_doc_comment)]
    Stop,
    /// The daemon as a launchd agent, kept running and restarted when it exits.
    #[command(subcommand, next_help_heading = OWNER, verbatim_doc_comment)]
    Service(ServiceCmd),
    /// The repos on the list.
    ///
    /// A worker runs `checkout list` too, a read that changes nothing, so a tool run in a worker (lightbox) finds each checkout's path and proving branch; every other `checkout` command is refused to it (`guarded`).
    #[command(subcommand, next_help_heading = OWNER, verbatim_doc_comment)]
    Checkout(CheckoutCmd),
    /// The host's issues.
    ///
    /// A worker runs `issue show` and `issue list` too, the tracker's reads, so a gate run under a worker reads the tracker as the landing's gate does; every other `issue` command is refused to it (`guarded`).
    #[command(subcommand, next_help_heading = OWNER, verbatim_doc_comment)]
    Issue(IssueCmd),
    /// The goals: each one thing the owner asked for, and the issues that make it, of any checkouts.
    ///
    /// Make one when what the owner asks for takes more than one issue, and file each for it (`issue add --goal N`); to answer how far it is, what it waits for and when it will be done, run `goal show`. An issue is of one goal or none (`issue show`'s and `issue list`'s `goal`). A goal has no priority and changes nothing of what starts when. An issue a worker files from one of its issues is part of it or beside it, as that worker says (`worker file --goal`); a closed one filed again is of the same goal.
    ///
    /// It is done when the owner can use it: every issue closed, and each that landed in a checkout with a `[cut]` in a cut installed here. One closed without landing does not hold it. With the setting `feishu_owner`, the owner is sent a card once it is done (what they can now see, each issue closed without its work done and why, and how long it took), again only if issues were put in it since; and one when it does not move (`goal show`'s `stuck`) and the watch has not cleared it by the end of its rounds, or of the time they take at most (`rounds_max`, `round_bound`, `round_again`), the same where only a person can clear it, which opens no round.
    #[command(subcommand, next_help_heading = OWNER, verbatim_doc_comment)]
    Goal(GoalCmd),
    /// Queue a Moon Tractor briefing for the configured owner or check its receipt on this host. Owner only.
    ///
    /// Off by default. With `feishu_owner` set, opt in with `factorium settings moontractor on`. Use `off` to stop new submissions. The usual sender retries accepted notices until Feishu confirms them. A quoted reply goes to the owner chat when configured, with the key alone identifying the briefing.
    #[command(subcommand, next_help_heading = OWNER, verbatim_doc_comment)]
    Moontractor(MoontractorCmd),
    /// Answers `{"workers": [...], "watch": {"dir"}}`, always an object, whatever the number of workers: the live workers (`--all`: the ended ones too), each with its `worker` id, the `checkout` and issue `number` it works, its `status` (`working`, `landing`, `finishing`, `waiting`, `ended`), `urgent`, its issue's mark, and the resources it `holds` and `waits_for`: each one's rule, who holds it, since, until, and who waits in line, in the order they start, each with its declared hold, its window, `urgent` when its issue is, and why it is not next (`behind `hold of FMGG`, a 5 min hold`, `waits for its window from 22:00`, `behind `fast gate of web#2`, an urgent issue's`). doctor's `resources` shows the same of every resource. `watch.dir` is the directory every session of the watch runs in, its absolute path, answered whether or not a watch is running: a session record that ran there is the watch's, no worker's. A worker's session runs in a directory of the data directory (beside the store) named for it, `role/issues/<checkout>-<number>-<attempt>` (`attempt`, answered here, counts the issue's workers from 1), where its issue names a role or its checkout a default one; else in `role/worker`, which those workers share. Its `worktree` is the session's other directory, and its environment holds `FACTORIUM_WORKER`, the `worker` id. So a session record that ran in `role/issues/factorium-802-1` is the worker with `checkout` factorium, `number` 802 and `attempt` 1; one in `role/worker` is told apart by its worktree, named the same way. It answers `cursor` too, the log's position before it read: `changes --since` it misses no change after the read.
    #[command(next_help_heading = OWNER, verbatim_doc_comment)]
    Workers {
        #[command(flatten)]
        all: agent_help::All,
    },
    /// Answers what was passed to a worker's session (`--worker`) or the watch's, oldest first: who from, the line typed, and how its delivery went: `typed` (a brief), `submitted` (it started a turn), `queued` (it waits behind the running turn; found taken in the session file on a later look, it was submitted), `brief` (written into a brief still to be typed), `not_typed` (the harness was not up, the terminal gone, the backend refused), or `missed` (typed, it started no turn and none runs: a dialog took it; or still unread 10 min after it was given).
    #[command(next_help_heading = OWNER, verbatim_doc_comment)]
    Outbox {
        #[arg(long)]
        worker: Option<Uuid>,
    },
    /// Answers the findings, each with its fix; the reading; `goals`: each open goal, a line each as `goal list` answers it (one any of which does not move is a finding too, `goal:<n>`); what the watch's reports leave to the owner (`human`); `watch`: its session's `terminal`, the `round` running, `last_round`, the latest round started (`n`, `episode`, `at` and `utc` when it started, `ended` ms, null while it runs; null: none since this was kept), how many `episodes` are open, and `not_running`, in plain words since when and why the watch is not running (its harness not up, its terminal gone; a look restarts it, and replaces a session that let a round be due 30 min with none started), null while it runs, and sent to the owner on Feishu once it stays so ten minutes; and `asks`: every issue that waits for a person, oldest first, with its title, its question (its body's first line after any "Based on …" line), when it started waiting and who left it so (`watch`, `session`, or `added` `--waiting-for-human`). Answer one with `issue ready` (do it), `issue close` (don't), or `issue comment` then `issue ready`; `starting`: the worker's start under way, its `issue` and `since` when its worktree is being made, beside the ticks (none: empty; a finding, `start:<issue>`, once it takes ten minutes); `decided`: the Decided records made since `decided --read`; `notices`: to whom on Feishu each ask, human item and digest goes (the setting `feishu_owner`), or why none does, the cards sent (`sent`), the answers followed (`follows`: `open`, and the `replies` sent), what fails to send, the last digest and the next, and `inbox`, why no inbox card nor look is sent while `lightbox inbox` answers nothing factorium reads; `reviews`: what `lightbox inbox` answers now, each project with something new to the owner, as the inbox card says it (the pictures whose comments of his were `acted` on, and those aligned with him that `changed`, not looked at since, and the text items waiting, `texts`), or with a review an agent waits on (`awaited`), or why it is unread (`why`), and when the next inbox card is due (`next`), sent only with something new; `ready`: each ready issue no worker holds, in the order the tick starts them (the `urgent`, then those `ahead`, a promotion's mutants issue or one filed `issue add --ahead`, then the rest), with what holds it (`holds`, each its `kind` and `why`; none: it may start now), the same verdicts `unstarted`, `capped` and `not_before` are read from; and `mutants`: each promotion that waits for its mutants issue (where slimfit holds the record of mutants at the base), with the issue and when the wait ends (`until`, `utc`, `left_s`), `mutants_bound` after its filing; a promotion that went on past a listing of its mutants that failed (slimfit refused it, could not start, or answered no listing) is a finding, `listing:<checkout>`, naming the range promoted without them, slimfit's fault and its fix, kept across restarts until `issue add-mutants` files that range's mutants issue, a later listing of that checkout succeeds or its slimfit.toml no longer sets `mutants_target`; `idle`: each checkout's idle work, its `last` run and `overdue`, null unless its tasks line is past `every` plus `tasks_bound` or never ran, and does not run now: `since` when (ms, `utc`; null: it never ran) and what holds it (`held`: the tasks window, with when it opens; its wait in the heavy queue; or another idle run); `cuts_held`: each checkout whose cuts are held for an issue that waits for a person (`hold --cuts`), with the issue (`on`), `why` and `since` (ms, `utc`): no cut of it starts by itself, and a failed or overdue cut of it is no finding, until that issue is readied or closed; `cuts_waiting`: each checkout whose cut found no room on its release host (its step or `wait` exited 75) and waits for its next try, in no queue meanwhile, with the `version`, `why`, `since` (ms, `utc`) the first such try, how many `tries` and when the `next` is (ms, `next_utc`): no finding until `cut_room_bound` (a setting) passed since the first; a landing's or a promotion's push that origin refuses in a row past `stall_bound`, or once where the repo is archived, is a finding, `push:<checkout>:landing` or `:promotion`, with how often, since when, git's words and when it is tried again (at most 15 min apart), until a push goes through; `moving`: each checkout's promotion and cut in flight, whichever process runs it, as its lock says: its `phase` (`making`, its work dir made beside the ticks, a base moved outside factorium merged there; `gating`, its heavy turn; `listing`, its mutants listed; `pushing`; `releasing`, a cut's `wait` for its release, off the heavy queue; `finishing`, a cut's tag, install and proof), `since` (ms, `utc`) and `holder` (one waiting its turn in the heavy queue is not in flight, and a promotion or cut in flight is no `unpromoted` or `uncut` finding, nor is one overdue until the ticks had `stall_bound` to start it, counted from the end of the promotion or cut before it, nor is a cut that waits in the heavy queue held by room or the CPU, until it has waited `stall_bound`, when `uncut` names the entry and what holds it); `landing`: each landing waiting, with its place in its checkout's line (the urgent first, then each as it asked) and `stack`: where it is in its checkout's stack (`depth`, 1 merged onto the proving tip; `on`, the commit it merged onto; `merge`; and its `gate`'s state, `its gate waits for <resource>` while a resource its `[gate] resources` names is held, `its gate waits for the daemon's swap to factorium <version>` while the daemon drains for one, `its gate waits for what this host lacks: <names>` while a check of its `[gate.needs]` fails, each a finding, `need:<checkout>:<name>`, with the fix the check says, `its gate waits to be asked for: the heavy queue holds no entry of it` until a tick asks for it), none while it waits to be stacked, and then `held`, why it is not: the daemon drains for a swap held past `swap_hold_max` (while the steps of a cut that declares no `wait` hold it, landings stack on), and a `landing:` finding of it starts no watch round; `readers_ended`: each stdin reader factorium ended in a live worker's background shell (`stall_bound`), with its `worker`, `issue`, `pid`, `command` and when (`at` ms, `utc`); `heavy`: each entry of the heavy queue, with `waits_for`, the resource whose slots are all held that it waits for (null: none), `held_why`, a waiting one's latest hold as the queue said it (`behind `cut of web`, a line move past its bound`, `room: …`; null: never held, or held before whys were kept), its `held` each kind of hold with when it began and why, and `cost`, the CPU its last runs took, in hundredths of a core (none: no run to learn from, read as 400); a running one with `start_load`, the host's reading as the queue read it (`load`, the load average in % of the cores; `cpu_busy`, %) at its start, and `waited_out`, true when it started past `memory_used_max_mib` once the oldest had waited out `queue_wait_bound`. A checkout's landings stack, each merged onto the one below and their fast gates run at once as the heavy queue has room, but for the resources its factorium.toml's `[gate] resources` names (a device one run may use at a time, declared with `settings --resource`), which they take in turn, each gate's limit starting once it holds them; proving moves to the deepest merge whose gate and every gate below it are green. Its promotion and cut run apart, each one at a time: its landings go on while its promotion's gate or its cut runs, as the three write different refs (proving, the base, a tag) from work dirs of their own, each push requiring the tip it read. It answers `cursor` too, the log's position before it read (null when the store is unreadable): `changes --since` it misses no change after the read.
    ///
    /// ## A worker's worktree no open issue owns
    ///
    /// Doctor lists a worker's worktree as `worktree:<path>` when no open issue owns it. Its issue may be closed, missing here, or on a later attempt that started afresh. The daemon discards empty ones beside the ticks. Doctor can still name one awaiting cleanup or one whose removal failed. Its fix is `discard`.
    ///
    /// ## How long a finding stands
    ///
    /// Findings are worked out anew at each read, so one is gone once what it names is; none is dismissed. Two tell of something past, and stand for a while after it: a resource given back because its holder died (`resource:<entry>:<resource>`), until its worker ends or asks for that resource again, for {const:GIVEN_BACK_MIN} min at most; and the host's memory guard's run of kills, each within {const:KILL_MIN} min of the one before, one finding however many (`memguard:kills:<kinds>`, `:rate<2^n>x` once its rate doubled, `:bound<N>` once `memory_used_max_mib` is given: a change of these opens a new round), for {const:KILL_MIN} min after its last. What a checkout's runs left in the host's shared temporary directory (`tmp:<checkout>`) stands too, for two days after the last run that left some, and so does that such a run was not judged (`tmp:unjudged:<checkout>`).
    ///
    /// ## What a run leaves in the shared temporary directory
    ///
    /// factorium measures landing gates, promotion gates and idle runs, including runs of the `tasks` line alone. It compares the run user's entries in `/private/tmp` (`/tmp` off macOS) at the start and end of each run. An entry made before the run started (by its birth time, else its ctime) is never new, even if the start's listing missed it. It groups the run's new entries still there at the end by prefix (`web-test.Ab12Cd` is `web-test.*`).
    ///
    /// A gate that reuses a recorded green has no run to measure. Cuts, `worker gate` and `worker exclusive` are never measured for leftovers, even when they run. To verify cleanup yourself, compare snapshots of the directory before and after the command.
    ///
    /// Leftovers appear as a quiet finding `tmp:<checkout>` naming each prefix, its entries and their size. factorium opens one issue on the checkout titled "Gates and idle runs leave entries in the shared temporary directory" and adds a comment for each later run that leaves something.
    ///
    /// A new entry is charged to the run only when its name ties it to the run's checkout: it starts with the checkout's name and a `-`, `.` or `_` (where several listed names fit, the longest is the one), or with a prefix the checkout declares, `tmp_prefixes` in its factorium.toml ([`factorium help factorium-toml`](help:factorium-toml)). One tied to no run is reported nowhere, so a repo whose runs name their entries otherwise declares how. A tied one named `<…>.<pid>.<random>` whose pid still runs as the run ends is in progress, not left; and one held as the run ends (it, or a file or unix socket under it, open or a working directory) by a process that ran before the run started, or descends from one that did, is another run's still going, such as a `worker exclusive` command's. What a process the run itself left behind holds is the run's. Where `lsof` does not say who holds what (it takes over two minutes on a loaded host), the run is charged with nothing: a quiet finding `tmp:unjudged:<checkout>` names the last such run, its new entries and why, and no issue is filed. One another session of the same checkout made beside the run, and holds no more, may still be charged; the issue's worker tells. factorium removes nothing there. While the disk is under its floor (`disk_floor_gib`), the disk's line in `unstarted` names the largest growth measured over the last two days: the checkout, the prefix, its entries and their size.
    ///
    /// The reports `sample` and `spindump` write there of a process (`web_2026-12-15_022718_v1ME.sample.txt`, `ruby_812.spindump.txt`) are charged to no run, whatever their names: any session diagnosing a process writes them.
    ///
    /// Whose an entry is, when one charged to your checkout may not be its own: `stat -f '%SB' <entry>` (macOS) says when it was made, `lsof +D <entry>` (a file: `lsof <entry>`; a unix socket: `lsof -nPw -U | grep <entry's name>`, as `lsof` names a socket as it was bound, e.g. under `/tmp` rather than `/private/tmp`) which processes hold it now, and `factorium changes --kind tmp --limit 100000` each run that left something, its `data.run` the `checkout`, `what` ran, `at` its end (ms), and each prefix `left`. Search your repo, and the tools its gate runs, for the prefix. An issue or comment keeps what the version of factorium running then judged, and is not judged again by a later one: `factorium issue show --help` says how to see which version holds a fix.
    #[command(next_help_heading = OWNER, verbatim_doc_comment)]
    Doctor,
    /// Answers what changed in the store after a cursor, `{"changes": [...], "cursor"}`, as agent-cli's `help database` says of a store that is an append-only log: the store is factum's log, and each event committed to it, in commit order, is one change. Each answers `cursor` (where it sits in the log), `at` (ms) and `utc` (when it was decided), `kind` (what it is of: `issue`, `goal`, `worker`, `checkout`, `line`, `stack`, `idle`, `heavy`, `settings`, `daemon`, `watch`, `tmp`, …), `id` (the uuid of that thing's stream), `event` (its type: `IssueOpened`, `IssueCommented`, …) and `data` (as recorded, except Moon Tractor notices give only their key); and, beside them, what factorium's other answers name that thing by: an issue's `checkout` and `number`, a worker's `worker` (its id) with its `checkout` and `number`, a checkout's own streams' (`checkout`, `line`, `stack`, `idle`) `checkout`, so a caller maps no uuid. The answer's `cursor` is the last change's (or, with none, where the read ended): pass it to `--since` next. A cursor is opaque: pass back the one an answer gave, as it is, never made or compared; one factorium did not hand out is refused `bad_cursor`, its fix to take `changes --limit 0`'s. The log is never pruned, so no cursor expires: any cursor handed out reads on from where it stood.
    ///
    /// A read that answers an object (`issue show`, `workers`, `doctor`) answers `cursor` too, the log's position before it read; one that answers an array (`issue list`, `checkout list`) does not: take `changes --limit 0`'s `cursor` first, then read, then follow `--since` that cursor. Either way a change may be seen twice, never missed.
    ///
    /// With `--follow` it is a stream, the store's changes as they commit: one line `{"event": <change>}` each, the log read every 20 ms (no daemon needs to run), until its reader goes: past `| head -1`, it ends quietly, exit 0, nothing on stderr, at the next change it cannot print. A store that fails ends it with the `{"error"}` line as its last.
    #[command(next_help_heading = OWNER, verbatim_doc_comment)]
    Changes {
        /// The cursor to read after, as an answer gave it; none: from the log's start.
        #[arg(long, verbatim_doc_comment)]
        since: Option<String>,
        /// Only the changes of this kind, as a change's `kind` names it (`issue`); the cursor moves past the others all the same.
        #[arg(long, value_name = "KIND", verbatim_doc_comment)]
        kind: Option<String>,
        /// At most this many changes; 0 answers none and the log's current cursor.
        #[arg(long, default_value_t = factorium_domain::changes::PAGE, verbatim_doc_comment)]
        limit: usize,
        /// Streams each change as it commits, as the command's help says, in place of answering once.
        #[arg(long, conflicts_with = "limit", verbatim_doc_comment)]
        follow: bool,
    },
    /// Answers the Decided records of the last 7 days, newest first, each with its number (`id`, D<n>), issue, who, what, options, chose, undo and when; `decided D17` (or `17`) answers that one record, whatever its age and whether it was read, and `overruled`: each overrule of it, oldest first, read from the owner's `Felix overrules D<n>:` comments on its own issue and on each follow-up filed to carry it out (`at`, `utc`, `text`, and `commented`: its own issue, or `filed`: the follow-up), the same reading that marks it overruled on the Feishu digest; such a comment on any other issue overrules nothing; `--read` marks every one made until now read, so doctor's `decided` leaves them out.
    ///
    /// `decided D17 --overrule "<text>"` undoes record D17 as the owner, `<text>` saying what to do instead. While the record's issue is open, it comments on it as the owner, as `issue comment` does (so its live worker hears it at once): `Felix overrules D17: <text>`, then the record's what and `Undo:` lines quoted; an issue waiting for a person is readied too, as `issue ready`. It answers `{"id": "D17", "commented": "web#4", "delivery": "submitted"}`, `delivery` and `undelivered` as `issue comment` answers them. Once the record's issue has closed, no worker is left to act on a comment: it files a ready follow-up on the same checkout, titled `Overrule D17: <the text's first line>`, its body `Based on <checkout> origin/<proving> <tip>.`, the record (who, what, Options, Chose, Undo), the owner's text, and the order to undo the decision as its Undo line says and then do what the text says. A closed issue takes no comment, so the overrule is kept as the owner's comment on the follow-up: `Felix overrules D17: <text>`, then `Its issue had closed: this issue carries it out.`. It answers `{"id": "D17", "filed": "web#9", "on": "web#4"}`. Refused: empty text (`no_text`), a name that is not D<n> (`bad_id`), a number no record has (`no_record`: `decided` lists the numbers). Run twice, it overrules twice: each run comments, or files, anew.
    #[command(next_help_heading = OWNER, verbatim_doc_comment)]
    Decided {
        /// One record's number: `D17`, or `17`.
        #[arg(verbatim_doc_comment)]
        id: Option<String>,
        #[arg(long, conflicts_with = "id")]
        read: bool,
        /// What the owner wants instead of record `id`'s decision: undoes it, as the command's help says.
        #[arg(long, requires = "id", verbatim_doc_comment)]
        overrule: Option<String>,
    },
    /// Answers where a checkout's issues spent their time, read from each attempt's steps (`issue show --steps`): all its issues, open and closed, or one (`12`), or a range (`198..222`); with `--since`, only each attempt's time from then on, one that ended before it left out. Each attempt's time is cut into parts that do not overlap, summing to its time: a moment two steps share goes to the first of waiting for a landing, a heavy command running, one queued, a park, a declared wait; the rest is the session's own (the engine and its tools). It answers `checkout`, `since`; `totals`: `issues`, `attempts`, `ms` (the attempts' time), `tokens` (`in`, `out`, summed over attempts whose harness says; all of an attempt's, whatever `--since`), `first_start`, `last_landing` and `wall_ms` between them (null: nothing landed); `split`: `heavy_queued` and `heavy_ran` (`ms`, and `by` command: `gate`, `exclusive`, `hold`; `heavy_queued` also `by_reason`, the kind of reason the queue held them, as a run's `held` in `issue show --steps`, `unknown` before a reason was kept), `landing` (`ms`, `green`, `red` with `ms` and `by` kind: `no_merge`, `gate_red`, `past_limit`, `regenerated`, `unknown` for one before its kind was kept; `other`: one that ended otherwise, or still lands), `waits` and `parks` (`ms`, `by` why), `rest`; `reds`: `count`, `by_kind`, and `files` that conflicted (`file`, `landings` it broke), most first; `landings`: how fast its issues landed, `issues_landed` (those with a landing that landed), `reds` and `reds_by_kind`, `to_land_median_ms` and `to_land_max_ms` (a landed issue's `split.landing.green`, its time from `done` to its landing; null: none landed), `heavy_queued_ms` (`split.heavy_queued.ms`), `issue_median_ms` (the median of the issues' `ms`; of an even count, the mean of the middle two); and `issues`: one row each, `number`, `title`, `attempts`, `ms`, `tokens`, and its own `split` and `reds`. All times are ms. With no checkout, it answers every checkout: `since`, and `checkouts`, a row each, its `checkout` and the fields of its `landings`, the same numbers its own `spent` gives for that `--since`.
    #[command(next_help_heading = OWNER, verbatim_doc_comment)]
    Spent {
        /// The checkout; none: every checkout, its `landings` alone.
        checkout: Option<String>,
        /// One issue's number (`12`), or a range of them, both ends in (`198..222`).
        #[arg(value_name = "N|FROM..TO", value_parser = numbers, requires = "checkout", verbatim_doc_comment)]
        numbers: Option<(u64, u64)>,
        /// Only the time from then: RFC 3339 with its offset (`2026-11-25T00:00:00+09:00`, or `Z`), ms since the epoch, or a span back from now (`24h`, `90m`, `30s`).
        #[arg(long, value_name = "TIME|SPAN", value_parser = Since::parse, verbatim_doc_comment)]
        since: Option<Since>,
    },
    /// Removes a worker's worktree that no open issue's attempt owns, as doctor names it, along with its terminals. Commits and uncommitted changes are kept on `<branch>-abandoned`, named in a comment on an open issue. Refused for any other path. Answers `why` doctor found it orphaned, `discarded`, the worktree, and `abandoned`, the branch its work is kept on. The daemon scans for and discards empty orphans beside the ticks. A tree is empty when its branch has no commits missing from origin's proving as last fetched, its files are clean, and no nested worktree holds work. Untracked files count. Ignored files and those matching `[gate] regenerated` do not. A later tick's `discarded` lists removals and failures. The watch reads what the last pass left.
    #[command(next_help_heading = OWNER, verbatim_doc_comment)]
    Discard { worktree: PathBuf },
    /// Promotes a checkout's proving branch to its base now: its gate, then a fast-forward. A tip a green landing pushed runs the slow steps alone (none when `slow` is absent or is `fast`); any other, the fast gate then the slow steps. Answers which ran in `gated`. A base that moved outside factorium (a commit pushed onto it by hand, a pull request merged into it) is merged into proving first: one merge commit onto the proving tip, never a rebase or a force, conflicts only in `[gate] regenerated` taking proving's copy; the fast gate then the slow steps run on the merge, proving is pushed to it and the base fast-forwarded to it, and the answer's `merged` holds the base commit, the proving tip it merged onto (`onto`) and the `commits` it brought in. A moved base is something to promote on its own: with nothing landed on proving since the last promotion it is merged, gated and promoted all the same, and the daemon does so within a minute of the move (it fetches a checkout with nothing else to do once a minute), however busy the checkout; once green a cut is owed as after any promotion. A merge that conflicts, or whose gate is red, is red on the proving tip, nothing pushed, the conflicting files named. Whatever the bound or a red tip says; but while a promotion of that checkout runs, the daemon's or another `promote`, it is refused, its answer naming the running one, which is left be. A promotion of a rolesmith library (its tip holds `library.toml`) then runs `rolesmith source update && rolesmith sync --global`, so its roles and `global.md` reach this host's global agent file: one that fails is answered in `global_sync` and is doctor's finding `rolesmith:global` until one works (one that missed a program as Homebrew installed it is tried again first, for up to 90 s; the daemon retries a failed sync beside the ticks every 5 minutes), and the promotion stands.
    #[command(next_help_heading = OWNER, verbatim_doc_comment)]
    Promote { checkout: String },
    /// Cuts a version of a checkout now, as its factorium.toml declares in `[cut]` ([`factorium help factorium-toml`](help:factorium-toml)). A checkout has one cut at a time: while one of it, the daemon's or another by hand, waits in the heavy queue or runs, it cuts nothing and answers `cut` null and `why` naming who holds it and its pid; doctor's heavy shows it as `cut of <checkout>`. Once that cut is recorded, run it again if a cut is still owed. A cut (this, or the daemon's) that failed in a step answers `failed` and `retries_at`: the daemon tries it once more `cut_retry` later (a setting), and it is a finding only if that fails too, whose fix names `hold --cuts` for a failure only a person can mend; the cut that retried one answers `retried`, the first try's why. One whose step exited 75, as its release host had no room, is tried again for as long as it takes (doctor's `cuts_waiting`), and is a finding only past `cut_room_bound` (a setting). While its cuts are held for an issue (`hold --cuts`), the daemon starts none of the checkout's, and this still tries. A version another host tagged, its formula not in Homebrew yet, is no failure: this tries its install once and answers `cut` null and `why`, the tag's commit and since when it was seen; the daemon asks again once a minute, and it is a finding past `formula_bound` (a setting). A cut that installs its formula then runs `rolesmith source update && rolesmith sync --global`, so the tap's agent tools reach this host's global agent file: one that fails is answered in `global_sync` and is doctor's finding `rolesmith:global` until one works (one that missed a program as Homebrew installed it is tried again first, for up to 90 s; the daemon retries a failed sync beside the ticks every 5 minutes), and the cut stands.
    #[command(next_help_heading = OWNER, verbatim_doc_comment)]
    Cut { checkout: String },
    /// Runs a checkout's idle work now, as `promote` and `cut` move the line now: its steps, then its tasks line, in its own clone at the base's tip, without waiting for an idle host or `every`. Through the heavy queue at background priority, it yields to nothing but the hold bound; `unqueue` ends it whole. Recorded as any run is (its start begins `every` again; but the daemon does not record its own run that is red on a program Homebrew was installing as it ran, and runs it again), its tasks filed by the same rule as the daemon's runs. Waits for it and answers its record: tip, at, green, took_ms, tail (the last lines of the last step it ran, the tasks line among them; on red, it starts with the step that failed, the limit passed, or why what the tasks line printed is no tasks, and when the tasks line ran it ends with the last lines of that line's stdout, so an `error` a tool answered there is in it), filed (the number of the issue of tasks it filed, in a list, empty when none), relisted (the issue whose list it rewrote, or null), closed (the issues of tasks it closed: folded into that one, or their tasks all gone). Refused when the base declares no `[idle]`, or while idle work of any checkout runs or waits on the host (one at a time), naming it and its `unqueue`.
    ///
    /// Idle work is what the base's factorium.toml declares in `[idle]`: its keys, with an example, are in [`factorium help factorium-toml`](help:factorium-toml). The steps run in order at the root of the clone, the tasks line after them, its stdout read for tasks and its non-zero exit red too; the first red step ends the run, so its tasks line does not run. The tasks line must work alone in a fresh clone, as it may run without the steps (below): what it needs (packages installed, a tool's own scan whose result the tasks read) goes in the line itself, before what reads it, joined with `&&`, its stdout sent to stderr (`npm ci >&2 && …`) if it may print JSON. A step is for work the tasks do without.
    ///
    /// The daemon runs it only while the host is idle, behind every other heavy command (a promotion, a cut, a worker's start, any other waiting); the first tick that finds the host busy ends it, unrecorded, so a worker that wants room waits at most a tick for it. Once a checkout's last run started more than `every` plus `tasks_bound` (a setting) ago, a busy host runs its tasks line alone, without its steps, at background priority, and a busy tick does not end it; with no room for it yet, it waits at its place in the heavy queue; an idle one runs it whole. So the steps may wait as long as the host stays busy, the tasks line never past `every` plus `tasks_bound`, but for the wait for room: what must run that often (a tool that files its own issues, answering `"tasks": []`) belongs in the tasks line, not a step.
    ///
    /// The tasks window (`tasks_window`, a setting, `00:00-08:00` by default) keeps that bound: on a busy host the tasks line starts only while it is open, so one that would fall due while it is closed starts in the window before, once `every` has passed. The longest gap between the starts of two runs is thus `every` plus `tasks_bound` (`every` plus 24 h by default), or, where `tasks_bound` is shorter than the time the window is closed each day (16 h by default), `every` plus that time; a wait for room in the heavy queue comes on top, and one that finds none before the window closes waits for the next. doctor's `idle` says when a tasks line is overdue, and what holds it. `checkout edit --no-idle` turns the daemon's runs off on this host alone (every host with a checkout of the repo would file the same tasks).
    ///
    /// The tasks line prints, after any lines naming what read the tasks (`slimfit --version`), one or more JSON answers each listing `tasks` (`slimfit next --all`'s; any other names itself in `by`, as `truefit next --all`); each task has a `kind`, its `files`, a `summary`, and the `steps` and `accept` its worker follows. Every task printed goes, in the order printed and with its whole JSON, into the checkout's one issue of idle tasks, titled `<n> idle tasks: <kinds>`, its `tasks` in `issue show` the list. None open: the run files it. One open that no worker has started: its list becomes what this run found, and it closes when the run found none. One a worker has started, or left to a person: the run files nothing. Its worker does the tasks in order, a commit each, lands them together, and begins no other once the tasks window (`tasks_window`, a setting) it started in has closed; the next run finds what it did not begin.
    ///
    /// Not listed: a task without a `kind`; one listed by an issue closed by a landing the tip read does not hold yet; and one a worker left with a why, by a line of a comment on its issue, `Left task <n>: <why>`. A task is told by its kind, its files and its summary without its numbers. A tool's keep in the repo is the other way a task is left undone. Issues of one task each, filed by older versions, are folded: of those no worker has started one takes the list, and the others close, the reason naming it. Answers are read past any line that is no JSON between them; each starts a line with `{`. Every JSON answer must hold a `tasks` array, an empty one (`"tasks": []`) when its tool has nothing to do, which files nothing and is green: a run is red when a step is red, the tasks line prints no JSON answer, or any answer lacks `tasks` (one tool's missing it reddens the whole run, whatever the others list); a red run files nothing, and is a doctor finding until a later one is green, retried on the next idle host once the base moves past its tip.
    #[command(next_help_heading = OWNER, verbatim_doc_comment)]
    Idle { checkout: String },
    /// Takes an entry (its id, as doctor's `heavy` lists it) off the heavy queue, waiting or running: one that does not move and holds the rest up. A running one is ended with every process it started. Its owner, if it still asks, queues again behind the rest. Answers `unqueued`, the entry as doctor's `heavy` lists it, and `ended`, whether a running one's processes were ended.
    #[command(next_help_heading = OWNER, verbatim_doc_comment)]
    Unqueue { entry: Uuid },
    /// The host's heavy queue, for a program of yours that is not a worker.
    #[command(subcommand, next_help_heading = OWNER, verbatim_doc_comment)]
    Heavy(HeavyCmd),
    /// Holds a checkout's landings (`--why`), or releases them (`--release`); with `--cuts`, its cuts instead, for an issue that waits for a person (`--by`). Answers `checkout`, `held`, the why its landings are held for, or null once released, and `cuts`, its cuts' hold (`on`, the issue; `why`; `since`, ms), or null.
    ///
    /// Cuts held, its landings and promotions go on, and a cut is still owed, but no cut of it starts by itself; `factorium cut <checkout>` by hand still tries. Hold them when a cut fails in a way only a person can mend (a certificate, a licence this host lacks) and an issue left to them says so: a failed cut is then no finding (`cut:`), nor is one overdue (`uncut:`), so neither opens a round of the watch's; doctor lists the hold in `cuts_held` (`checkout`, `on`, `why`, `since`, `utc`), beside that issue in `asks`. An issue blocked on `<checkout>#N@cut` names the hold in its unmet wait (`held`), and a goal that does not move for it names it too (`goal show`'s `stuck`), and opens no round while each of its stuck issues waits for a person or for a cut so held. Once the issue is readied or closed (or is gone), the next tick releases the hold and owes the cut again, a failed one too (its line says `cuts_released`); `--cuts --release` releases it at once. Holding again replaces the issue and the why. Refused `not_waiting` for an issue that does not wait for a person.
    #[command(next_help_heading = OWNER, group = clap::ArgGroup::new("cut_what").args(["by", "release"]), verbatim_doc_comment)]
    Hold {
        checkout: String,
        #[arg(long, required_unless_present_any = ["release", "by"])]
        why: Option<String>,
        #[arg(long)]
        release: bool,
        /// Holds or releases its cuts, not its landings: `--by` and `--why`, or `--release`.
        #[arg(long, requires = "cut_what", verbatim_doc_comment)]
        cuts: bool,
        /// The issue its cuts are held for, one that waits for a person; `--why` is required with it.
        #[arg(long, value_name = "CHECKOUT#N", value_parser = IssueRef::parse, requires_all = ["cuts", "why"], conflicts_with = "release", verbatim_doc_comment)]
        by: Option<IssueRef>,
    },
    /// The kit: the checkouts pinned to one engine. The engine, model and account a session starts on are stablehand's pick (`stablehand pick`), walking its order (`stablehand order show`), and so is the command each engine starts with (`stablehand command set|show`), followed by factorium's own arguments: an engine stablehand keeps none for starts on its bare program with its stock arguments. With stablehand missing or failing, claude-code alone starts, by `claude --dangerously-skip-permissions`, on the host user's own login.
    #[command(subcommand, next_help_heading = OWNER, verbatim_doc_comment)]
    Kit(KitCmd),
    /// Answers the engine accounts as stablehand's books say now: the `accounts` of `stablehand status`, each with its windows and pace. stablehand is their one home: none is kept here.
    #[command(next_help_heading = OWNER, verbatim_doc_comment)]
    Accounts,
    /// Answers the settings: a list of every one; with a name, that one alone, an object; with a value too, sets it, then answers it. Each is `{"name", "value", "unit", "default", "what"}`: `value` a whole number in `unit`, but a text setting's (`unit` `text`: {const:TEXT_SETTINGS}) text, set as it is given (`""` unsets it, back to its `default`), and `null` while it is unset with no default; `default` `null` where there is none; `what`, what it does. With `feishu_owner` set, each issue that starts waiting for a person and the owner's part of each watch report are sent to him on Feishu as a card, at once, through `lark-cli` as its bot, and the Decided records made since the last digest once a day at `digest_at`, with an inbox card of what is new to him in lightbox (`lightbox inbox`), a line for each project with something new, and each review an agent waits on (`lightbox review`) sent at once; with `owner_chat_dir` set too, what each Claude Code session run in that directory says to him, read from its session files at each tick: a turn's final message once it ended, and each question it asks (AskUserQuestion) at once, marked a question, but nothing of a turn the owner chat typed itself (its answer is replied) or one interrupted, and nothing written before the daemon first read the files; each sent once, and an ask's card replaced once it stops waiting. The owner answers on Feishu: each tap of a card's button or form, and each reply quoting a card, is heard by a `lark-cli event consume` listener the daemon keeps running and applied once, as his command (`issue ready`, `issue close`, `issue comment`, `decided --overrule`, or a closed issue filed again), against the issue's or record's standing now; a tap is answered on its card at once, a message by the bot. Each answer that acted on an issue (all but a close) is then followed on it, and replied to in Feishu, once each: the worker that took it (its engine and account), its first comment after the answer, and how it ended (landed, closed, or waiting for him again), or, `follow_bound` after the answer, that no worker took it, with its status and waits. doctor's `notices` says to whom, or why nothing is sent, the cards sent, the follows open and their replies, and what fails to; one failing past `notice_bound`, or a listener not ready for `listen_bound`, is a finding. `tasks_window` (`00:00-08:00` by default, in the host's local time; it may pass midnight; `off` turns it off) is when the issues idle work files start: outside it each stays ready, held by the window (doctor's `ready` names it and when it opens; no finding), and inside it they start after the other ready ones; an urgent one, one an open issue the window does not hold waits for, and one already started are not held, and the tasks line a busy host runs late (`factorium help idle`) starts only inside it too.
    ///
    /// With `--resource <name>`, the host's named resources instead (a device every checkout's workers share): with `--slots`, declares it (how many hold it at once; 1 is a mutex) and `--note` (what it is); with `--remove`, takes it away. A resource that can die under its holders (Docker in a VM) declares `--probe`, a shell line run each tick before the lines ask for their gates, exit 0 when it is up (`docker info`), and `--repair`, a shell line that brings it back (`colima stop --force; colima start`): a probe failing (or past 10 s) makes it down, and every heavy command and gate asking for it waits (`waits for docker, which is down: …`) instead of starting, until a tick's probe finds it up; its repair runs beside the ticks (at most 600 s), once in a down episode, once 3 probes in a row have failed (one a tick; a probe that passes in between makes it up and starts the count again), while an entry waiting in the heavy queue asks for it (a gate, a worker's command or hold, `heavy run`; one waiting for its daily window does not count until it opens) and no running entry holds it; or, with nobody asking, once it has been down the setting `down_bound` and no running entry holds it, since work that does not ask (an idle run, a worker's own test run) may need it too. Within that bound and with nobody asking it stays down quietly, its probes still run and counted, so one turned off by hand (`colima stop`) for longer than the bound is repaired: take its `--probe` away to keep it off; factorium never stops one that is up. A command that uses such a resource should ask for it (`worker exclusive --resource <name>`, a gate's `resources`): it then waits while the resource is down, and its asking repairs it without waiting for the bound. While an entry so asks for it or holds it, or it has been down past `down_bound`, doctor names it (`resource:<name>:down`): since when, what the probe said, its repair's state (waiting for failed probes, with how many so far, on the next tick or on a holder, running, or ran and still down) and how many wait; daemon.log's tick lines carry `probed`: down, up, repairing, repaired. Answers every resource declared; doctor's `resources` (and `workers`', `heavy depth`'s) list each from its declaration on, with its rule, whether or not anything asked for it since. A change of slots applies to the queue from the next ask for it. `host`, the machine's load by the room rule, is never declared.
    ///
    /// A worker runs `settings` and `settings <name>` too, reads that change nothing, so a tool run in a worker (frictionfit) reads a setting; with a value, even `""`, or any flag, it is refused to it (`guarded`).
    ///
    /// ## The settings
    ///
    /// Each with its default, which the host's owner may have changed:
    ///
    /// {const:SETTINGS}
    ///
    /// ## What is read of lightbox
    ///
    /// The inbox card, each review's card and doctor's `reviews` are made from `lightbox inbox`, the one lightbox command factorium runs. Of each row of its `inbox` list these fields are read, and no other, so lightbox may change or drop the rest:
    ///
    /// - `project`: its name; a row without it makes the whole answer unread.
    /// - `alignment.acted`: how many pictures had the owner's comments acted on, not looked at since.
    /// - `alignment.changed`: how many pictures aligned with the owner changed, not looked at since.
    /// - `pending.text`: how many text items wait.
    /// - `awaited[].review`: the id of a review an agent waits on; its card is sent once for each id.
    /// - `awaited[].batch`: that review's batch.
    /// - `awaited[].since`: when its batch was added, in seconds since the epoch.
    ///
    /// A number that is missing is read as 0, a missing `awaited` as none.
    #[command(next_help_heading = OWNER, verbatim_doc_comment)]
    Settings {
        name: Option<String>,
        value: Option<String>,
        #[arg(long, value_name = "NAME", conflicts_with_all = ["name", "value"])]
        resource: Option<String>,
        #[arg(long, requires = "resource", conflicts_with = "remove")]
        slots: Option<u64>,
        #[arg(long, requires = "slots")]
        note: Option<String>,
        #[arg(long, requires = "slots")]
        probe: Option<String>,
        #[arg(long, requires = "probe")]
        repair: Option<String>,
        #[arg(long, requires = "resource")]
        remove: bool,
    },
    /// Shows one topic of this manual (`factorium help factorium-toml`), all of it (`factorium help all`), or one command's help, as its `--help` does (`factorium help issue show`). Any session runs it. Markdown, not JSON; a name that is no command and no topic is refused (`no_help`), naming those there are.
    #[command(next_help_heading = OWNER, verbatim_doc_comment)]
    Help {
        /// The topic, or the command's words; none: what `factorium --help` answers.
        #[arg(value_name = "TOPIC|COMMAND", verbatim_doc_comment)]
        of: Vec<String>,
    },
    /// A worker's commands.
    ///
    /// A worker runs these and, of the owner's, only the reads that change nothing: the tracker's, `issue show` and `issue list`, the list of repos', `checkout list`, the host's, `spent`, `doctor`, `workers` and `changes`, and the settings', `settings` and `settings <name>` (no value, no flag); and any command's help (`help <command>`, `<command> --help`). Every other command is refused to it (`guarded`): a worker writes only its own issue, through these (`worker comment`, `worker file`), never another's.
    #[command(subcommand, next_help_heading = "Run by a worker", verbatim_doc_comment)]
    Worker(WorkerCmd),
    /// The watch's commands. The watch runs every owner command too, but `stop`.
    #[command(subcommand, next_help_heading = "Run by the watch", verbatim_doc_comment)]
    Watch(WatchCmd),
    /// The hook a session runs before each tool call: refuses what its session may not run.
    #[command(hide = true, next_help_heading = "Run by a session's hook", verbatim_doc_comment)]
    Guard { harness: String },
}

#[derive(Subcommand)]
pub enum ServiceCmd {
    /// Writes the agent to ~/Library/LaunchAgents and loads it in place of any previous agent. The agent uses this database and the installing shell's PATH and non-empty proxy environment variables (`http_proxy`, `https_proxy`, `all_proxy`, `no_proxy` and their uppercase forms). Run it from a shell that finds git, the backend, stablehand and the engines' programs. Choose `--session login` (`gui/<uid>`) when the daemon needs the login keychain (for example a GitHub login `gh` keeps there), at the price of stopping at logout; choose `--session background` (`user/<uid>`) to run with no desktop login. Without `--session`, keeps the session of the agent already installed (and uses `background` when none is installed). For `background`, a boot loads no Background agent, so after one the first other command (doctor among them) loads it again, unless `stop` stopped it; `login` loads at desktop login. Answers `installed`, the agent's file, `service`, its label, and `session`, the session it used.
    #[command(verbatim_doc_comment)]
    Install {
        /// Launchd session: `login` (`gui/<uid>`, sees the login keychain, stops at logout) or `background` (`user/<uid>`, runs with no desktop login). Defaults to the installed agent's session, else `background`.
        #[arg(long, value_enum, value_name = "login|background", verbatim_doc_comment)]
        session: Option<Session>,
    },
    /// Unloads the agent and deletes its file. Answers `removed`, whether there was a file to delete, and `file`, its path.
    #[command(verbatim_doc_comment)]
    Remove,
    /// Answers the agent's definition as `install` would write it: `label`, `session`, `file` and `plist`.
    #[command(verbatim_doc_comment)]
    Show {
        /// Launchd session to show (`login` or `background`). Defaults to the installed agent's session, else `background`.
        #[arg(long, value_enum, value_name = "login|background", verbatim_doc_comment)]
        session: Option<Session>,
    },
}

#[derive(Subcommand)]
pub enum CheckoutCmd {
    /// Puts a repo on the list. It needs an `origin` holding the base; a proving branch origin lacks is made at the base. Answers it, with `warnings`: each fit configured at the base's root that its gate never runs, as doctor finds it (`checkout show`). How the repo says what gates and cuts it: [`factorium help factorium-toml`](help:factorium-toml).
    #[command(verbatim_doc_comment)]
    Add {
        /// Its name: ASCII letters, digits, `-`, `_` and `.`, nothing else (refused `invalid_name`). Its issues are written `<name>#N`, `N` a decimal from 1 without leading zeros, wherever factorium writes or reads one (`--blocked-by`, notes, `issue show`).
        name: String,
        path: PathBuf,
        #[arg(long, default_value = "main")]
        base: String,
        #[arg(long, default_value = "proving")]
        proving: String,
        /// Its default role: a directory, by its absolute path, that a worker of an issue naming no role starts with (an issue's own role wins).
        #[arg(long, value_name = "DIR", verbatim_doc_comment)]
        role: Option<String>,
    },
    /// Names a checkout's default role (`--role`), or takes it away (`--no-role`), for the workers that start from now; turns its idle work off on this host (`--no-idle`), or back on (`--idle`). Answers the checkout as `checkout show` does.
    #[command(verbatim_doc_comment, group(clap::ArgGroup::new("edit").required(true).multiple(true)
        .args(["role", "no_role", "idle", "no_idle"])))]
    Edit {
        name: String,
        #[arg(long, value_name = "DIR", conflicts_with = "no_role")]
        role: Option<String>,
        #[arg(long)]
        no_role: bool,
        /// Its idle work runs on this host, as the repo's `[idle]` declares.
        #[arg(long, conflicts_with = "no_idle", verbatim_doc_comment)]
        idle: bool,
        /// Its idle work runs not on this host: no idle run, no `tasks_bound` run, no task filed; `factorium idle` by hand still runs it. `list` shows it as `idle_off`.
        #[arg(long, verbatim_doc_comment)]
        no_idle: bool,
    },
    /// Takes a repo off the list: stops its live workers and running or waiting heavy commands (landing, promotion and worker gates, cuts, idle runs, holds) and any cut release waiting off the queue, ending their processes. Each stopped worker's terminal closes and its issue is released; its worktree and branch stay on disk with all commits and uncommitted changes kept.
    ///
    /// Kept in the store: its open issues (none start while it is off the list, and they can still be read or closed), its kept worktrees, and the goals it is part of (its issues alone open no finding and start no watch round; an issue that landed and was cut before removal still counts as done; a goal of other checkouts too still goes by those). Its findings (`tmp:<name>`, `failing:<name>`, `need:<name>:*`, line and worktree findings) clear while it is off the list. To bring it back with its open issues, kept worktrees and goals resumed, run the `checkout add` command answered in `bring_back` (`checkout edit --no-idle` again if idle work was off here).
    ///
    /// Answers `{"name", "removed": true, "stopped": {"workers", "heavy", "release"}, "kept": {"open_issues", "worktrees", "goals"}, "bring_back"}`. Refused `not_listed` when it is not on the list.
    #[command(verbatim_doc_comment)]
    Remove { name: String },
    /// Answers the checkouts on the list: a JSON array, by name, each an object of these fields (a removed checkout is not answered):
    /// - `name` (string): what every other command calls it.
    /// - `path` (string): its repo's directory on this host. Its origin is not in the answer: `git -C <path> remote get-url origin` reads it.
    /// - `base` (string): the branch promotion moves landed work to (`add --base`).
    /// - `proving` (string): the branch workers' changes land on, where the gate runs (`add --proving`).
    /// - `role` (string or null): its default role directory (`edit --role`), or null.
    /// - `idle_off` (bool): its idle work is off on this host (`edit --no-idle`).
    ///
    /// An array, it answers no cursor: to follow on from it, take `changes --limit 0`'s `cursor` first, then list, then `changes --since` that cursor: a change may be seen twice, never missed.
    #[command(verbatim_doc_comment)]
    List,
    /// Answers one checkout, and each fit configured at its base's root as last fetched (`slimfit.toml`, `truefit.toml`, `docfit.toml`): `call` its check (truefit's `truefit check`); its `state` is `run` (`in`: the file of the gate that calls its check; `also`: the file that makes the fit's older call too, doctor's quiet `twice:` finding), `legacy` (the gate makes only the older call: `runs` it, `truefit contract`, which checks the stand-ins' cases alone, `in` which file, doctor's quiet `legacy:` finding), `left_out` (`why`: the reason `[gate.left_out]` in its factorium.toml gives) or `unrun` (`add_to`: the file its check belongs in; doctor's `unrun:` finding). The scan follows the repo's scripts both gates run, through any number of wrappers: a command's program given as a path (`./gate.sh`, `scripts/fast`) or the script handed to a shell (`sh x`, `bash -eu x`, `. x`, `source x`), past its `VAR=value` assignments, where the base holds that file; never an argument, an assignment or a redirection. A call counts on a line that is not a shell comment; truefit's only as a command of its own: not a longer word (`truefit checks`), `next`, `promise`, or a run with `--real`. Refused `bad_declaration` where its factorium.toml does not read: fix what the message names.
    #[command(verbatim_doc_comment)]
    Show { name: String },
}

#[derive(Subcommand)]
pub enum MoontractorCmd {
    /// Read one UTF-8 JSON object from stdin, up to {const:BRIEF_INPUT} bytes. Queue it locally for the owner. Refused `moontractor_off` unless both `moontractor` is on and `feishu_owner` is set.
    ///
    /// - `{"kind":"digest","date":"YYYY-MM-DD","changes":[{"text":"What changed"}]}` once per host-local date. Use today for a new digest and include only changes since the last briefing, 1 to {const:BRIEF_ITEMS} items. Moon Tractor chooses the morning time.
    /// - `{"kind":"alert","id":"p7","reason":"action","text":"What needs a decision"}` once per stable, nonsecret id of 1 to {const:BRIEF_ID} ASCII letters, digits, underscores or hyphens. Use `action` for a required owner action or decision, `imminent` for imminent harm or a deadline, `requested` for an explicit notification request.
    ///
    /// Each alert or change may include `"card":"…"` naming the exact ask or goal card for that event. Copy `data.key` from `changes --kind notices` (Queued or NoticeSent). Already queued or sent cards cover those items. Use nonblank plain text, LF only among controls, up to {const:BRIEF_TEXT} UTF-8 bytes of text in total. Invalid input, extra fields and unknown card keys are refused `bad_briefing`.
    ///
    /// Answers `{"key":"alert:p7","status":"queued","duplicate":false}`. See `moontractor receipt` for status. Retry the same object after a lost answer, even after midnight. Only a repeat answers `duplicate` true. A different submission for the key is refused `moontractor_conflict`. The local store keeps the original. Answers and `changes` omit the content.
    #[command(verbatim_doc_comment)]
    Submit,
    /// Look up a local receipt even while submissions are off. Answers `key`, `duplicate` false and `status` of `unknown`, `queued` (including retrying), `covered` (every item already has a card), or `delivered` (Feishu returned a message id). Only delivered confirms a send. An invalid key is refused `bad_briefing`.
    #[command(verbatim_doc_comment)]
    Receipt {
        /// `digest:YYYY-MM-DD` or `alert:ID`.
        key: String,
    },
}

#[derive(Subcommand)]
pub enum GoalCmd {
    /// Makes a goal. Answers it, as `show`, its number `goal`. Refused without a name or the owner's words (`no_name`, `no_words`), for an issue there is not (`no_issue`) or of another goal (`other_goal`).
    #[command(verbatim_doc_comment)]
    Add {
        /// Its name, in the owner's language: the cards they are sent name it by this.
        #[arg(verbatim_doc_comment)]
        name: String,
        /// The owner's words that asked for it, as they said them: a worker who files from one of its issues judges by them whether the new one is part of it.
        #[arg(long, verbatim_doc_comment)]
        words: String,
        /// Its issues, as for `put`; more can be put in later.
        #[arg(value_name = "CHECKOUT#N[: LINE]", verbatim_doc_comment)]
        issues: Vec<Part>,
    },
    /// Changes a goal's name or the owner's words. Answers it, as `show`.
    #[command(verbatim_doc_comment, group(clap::ArgGroup::new("edit").required(true).multiple(true).args(["name", "words"])))]
    Edit {
        goal: u64,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        words: Option<String>,
    },
    /// Puts issues in a goal, open or closed, of any checkouts: all of them or, refused, none. Answers it, as `show`. One of it already takes the line it is given. Refused `other_goal` for one of another goal: an issue is of one goal or none, so `take` it out there first.
    #[command(verbatim_doc_comment)]
    Put {
        goal: u64,
        /// An issue, and, where the owner will see something once it is done, what, in a line in their language: `"web#3: the login page has one field"`. The line is told them when the goal is done.
        #[arg(required = true, value_name = "CHECKOUT#N[: LINE]", verbatim_doc_comment)]
        issues: Vec<Part>,
    },
    /// Takes issues out of a goal: all of them or, refused (`not_in_goal`), none. They stay as they are. Answers the goal, as `show`.
    #[command(verbatim_doc_comment)]
    Take {
        goal: u64,
        #[arg(required = true, value_name = "CHECKOUT#N", value_parser = IssueRef::parse, verbatim_doc_comment)]
        issues: Vec<IssueRef>,
    },
    /// Answers the open goals, an array, a line each: `goal` (its number), `name`, `state`, how many of its issues (`of`) are `done`, `under_way` and `waiting`, the issues that wait for the owner (`asks`) and those that do not move (`stuck`), and `when`: `from` and `to`, or `why` no time is given. With `--all`, the goals done and those dropped too.
    #[command(verbatim_doc_comment)]
    List {
        #[command(flatten)]
        all: agent_help::All,
    },
    /// Answers how a goal stands, worked out now from its issues and never kept: `goal`, `name`, `words`, `at` (ms, made), `state` (`open`, `done`, `dropped`), `dropped` (`why`, `at`) and `of`, how many issues it has; and each of them in one of:
    /// - `asks`: it waits for the owner, and `why`. Answer it as doctor's `asks`.
    /// - `done`: closed, and, landed in a checkout with a `[cut]`, in a cut installed here; what the owner `sees` of it, its `reason` (`landed as <commit>`, or why it closed without landing) and whether its work was `finished`.
    /// - `under_way`: `at` what (`working`; `queued`: its heavy command waits in the queue; `watch`: its worker waits for the watch; `landing`; `cut`: landed, its checkout's cut not made yet) and `since` when (ms, `utc`): its worker's start, while it lands too; its landing only at `cut`; null while its worker is not yet recorded started.
    /// - `waiting`: what it waits `for` that is not met (none: only its start, see doctor's `ready`), and how many issues must land one after another before it starts (`ahead`).
    ///
    /// `stuck` names each of those that does not move as things are, its `cause` and, said, `why`. A `cause` is an object of one key, its kind, which holds its fields; what it waits for may be however far down the line:
    /// - `unlanded`: it waits for an issue (`on`) closed without its work done, and the `reason` it closed with.
    /// - `removed`: it waits for an open issue (`on`) whose checkout is off the list.
    /// - `person`: it waits for an issue (`on`) that waits for a person, and `why` (null: not said).
    /// - `circle`: it waits for an issue (`on`) that waits for it.
    /// - `circled`: it waits, outside it, for an issue in a circle of waits (`on`), which waits for `through`.
    /// - `uncut`: it waits for a cut its `checkout` does not make, and `why`.
    /// - `cut_held`: as `uncut`, the cuts of its `checkout` being held for an issue (`on`) that waits for a person, `why`, and `since` when they are held (ms).
    /// - `long`: it is under way (`ms`, from its worker's start) longer than the `longest` (ms) any of its checkout's last `landings` (40 at most) took. Its `ms` and the minutes under way in the `why` beside `cause` both grow at each read: tell one stuck from the next by its issue and kind, not by these.
    ///
    /// `when` is when it will probably be done: `from` and `to` (UTC; `from_ms`, `to_ms` from now), and what that rests on: `line`, the longest line of waits left, its own and its issues' that are not the goal's, cuts among them; and `pace`, of each checkout in it: how many recent `landings` it is read from, and the range one takes from its worker's start (`landing_ms`) and from its landing to its cut (`cut_ms`). The range runs from the pace's lower quartile to its ninth tenth. It knows nothing of what each issue asks, nor of issues filed later: tried on lines of waits that had landed, about half ended within it and a third later. `why`, in place of a time: something is stuck or waits for a person, or a checkout has fewer than 5 landings (or cuts) to go by.
    #[command(verbatim_doc_comment)]
    Show { goal: u64 },
    /// Drops a goal the owner wants no more, and why: kept, no longer open, nothing of it told. Its issues stay as they are, of no goal: close those not wanted either (`issue close`). Answers it, as `show`.
    #[command(verbatim_doc_comment)]
    Drop {
        goal: u64,
        #[arg(long)]
        why: String,
    },
}

#[derive(Subcommand)]
pub enum IssueCmd {
    /// Makes an issue, numbered one past the checkout's last. Answers it as `issue show` does, its `number` the new one's. Refused: a title or body empty or only whitespace (`no_title`, `no_body`): a worker takes a ready issue at once and acts on its body alone (The body, below). Refused `maybe_duplicate`, as `worker file` is, while the checkout holds open issues workers filed (`worker file`) in the last `duplicate_window` (a setting, 6 h), listing each in its message (each listed issue is a line of its own that starts `- ` at the line's start, `- <checkout>#N "<title>", filed <when> from <by>:`, its first lines below it indented four spaces: a program reads the listed numbers as the N after `#` on each line starting `- `): comment on the one you meant instead (`issue comment`), or add it with `--distinct-from "N: why"` for each listed, kept on the new issue as your comment.
    ///
    /// ## One change, one issue
    ///
    /// An issue holds everything that changes the same code for one purpose, its parts in order, a commit or more each. There is no limit of size, and that a part could be accepted alone is no reason to split: a worker who cannot finish a part hands in those before it and files the rest. Split only when:
    ///
    /// - `parallel`: the parts can run at the same time, changing different code;
    /// - `sooner`: the owner can use the first part by itself sooner, and it is worth it; or
    /// - `must`: they must be apart: another checkout, or a wait for a release.
    ///
    /// So an issue that waits for one of its own checkout no worker has started is refused `not_apart`, naming that one: put this in it (`issue edit`), or give the reason that holds, `--apart "sooner: <a sentence>"`. Not refused: a wait for an issue under way, for one of another checkout, or for a cut.
    ///
    /// ## What it waits for
    ///
    /// Read the checkout's open issues first (`issue list <checkout>`), and give every block here: added later, it may come after a worker's start.
    ///
    /// - Block on an issue only when this one needs its result in the code, or one under way changes the same code: the same command, output or module, whether or not a body names the file.
    /// - Better with it but fine without: no block; the body says "use it if it has landed, do not wait for it".
    /// - An issue that only measures (a soak, a bench, a run on a device) blocks none that changes code.
    /// - A migration that deletes the old waits for every part of its replacement.
    ///
    /// ## The body
    ///
    /// Read the code at origin's proving branch, fetched, and use the words of the repo's `GLOSSARY.md` and keep to its `docs/adr/`. The body holds:
    ///
    /// - `Based on <checkout> origin/<proving> <commit>.`: written for you as its first line, with the tip now, when no line begins `Based on `. Write it yourself only for another commit.
    /// - What was seen, with its evidence: a command and what it printed, a file and line, another issue.
    /// - What to do, and its acceptance as checkable lines.
    /// - Where its numbers go: one a decision rests on, in that decision's ADR with the command that measures it; one that only proves acceptance, in a comment on the issue. Neither in a README, an agent doc or a skill.
    /// - Each decision you made while filing, as a Decided record (`decided` lists them):
    ///
    ///       Decided (<who>, for <owner>): <what, one line>
    ///       Options: <the real ones>
    ///       Chose: <which>, because <why>
    ///       Undo: <how to take it back>
    ///
    /// The owner's sessions and the watch file with this command, a worker with `worker file`. factorium runs no hook or command of yours before or after it files: what it checks is what this help refuses.
    #[command(group = clap::ArgGroup::new("waits").multiple(true).args(["waiting_for_human", "blocked_by"]), verbatim_doc_comment)]
    Add {
        checkout: String,
        title: String,
        /// Reads the body from this file; `-` reads stdin.
        #[arg(long, verbatim_doc_comment)]
        body_file: Option<PathBuf>,
        /// Waits for a person from the start: no worker takes it until a person readies it. Only for spending money or a step only the owner's own hand can do; to keep a worker off it for anything else, block it.
        #[arg(long, verbatim_doc_comment)]
        waiting_for_human: bool,
        /// Starts it ahead of the ordinary ready issues, those filed before it too, behind the urgent and beside a promotion's mutants issue (among these the ordinary order holds: in one checkout, the one ready longest first): for one whose answer is worth less each hour, such as a release's QA trial. It orders only who takes the next free slot: a checkout at its cap (`workers_per_checkout`) holds it, unlike a mutants issue, and blocks, its time and admission hold it as any other. Kept on the issue, shown as `ahead`. `worker file` has none.
        #[arg(long, verbatim_doc_comment)]
        ahead: bool,
        /// Why it waits, repeat for each wait. After a `--blocked-by`, that block's why, required with each: kept with it and shown in `issue show`'s `waits` and doctor's `parked` (`--blocked-by 3 --why "its schema" --blocked-by 5 --why "its API"`). Before any `--blocked-by`, the person's, as `wait-for-human --why` gives one, shown in doctor's `asks`. One `--why` with one `--blocked-by`, before or after it, is the block's, and the person's too with `--waiting-for-human`. Refused: a second `--why` for the same wait (`why_twice`), one before any `--blocked-by` without `--waiting-for-human` (`why_unbound`).
        #[arg(long, requires = "waits", verbatim_doc_comment)]
        why: Vec<String>,
        /// Where each `--why` stands: how many `--blocked-by` come before it.
        #[arg(skip)]
        after: Vec<usize>,
        /// An issue it waits for, repeat for each: `N` of its checkout; `<checkout>#N` of another, until it lands; `<checkout>#N@cut`, until a cut of that checkout holds its landing (and installs it). Refused without a `--why` after it: the code it needs from that issue. Two issues that only use the same device or host do not block each other: that is a resource (`settings --resource`).
        #[arg(long = "blocked-by", value_name = "[CHECKOUT#]N[@cut]", verbatim_doc_comment)]
        blocked_by: Vec<Blocker>,
        /// No worker takes it before this time: RFC 3339 with its offset (`2026-11-23T14:34:37+09:00`, or `Z`), or ms since the epoch.
        #[arg(long, value_name = "TIME", value_parser = when::parse, verbatim_doc_comment)]
        not_before: Option<i64>,
        /// The role its worker plays: a directory, by its absolute path, whose rules (CLAUDE.md) and skills (.claude/skills) its worker starts with beside factorium's worker rules. Read, never written. One holding a rolesmith.toml is checked beside the daemon's ticks (`rolesmith doctor --project DIR`), a program it lacks installed, again once its record or the programs on PATH change, and on a period; until its first check, and while it lacks anything, its issues wait, and doctor names what.
        #[arg(long, value_name = "DIR", help_heading = agent_help::FIELDS, verbatim_doc_comment)]
        role: Option<String>,
        /// The engine account its worker starts on, by its name in stablehand, by the command stablehand keeps for its engine. Refused unless `stablehand account show NAME` knows it and a session may start on it here. While stablehand's pick passes it over (at its limit, or full) its issue waits.
        #[arg(long, value_name = "NAME", help_heading = agent_help::FIELDS, verbatim_doc_comment)]
        account: Option<String>,
        /// The model its worker starts on, by the id its engine starts it with (`agy models`: `claude-opus-5-5-high`): stablehand's pick is asked for it (`stablehand pick --model`), tried after the order's own where the order does not list it.
        #[arg(long, value_name = "MODEL", help_heading = agent_help::FIELDS, verbatim_doc_comment)]
        model: Option<String>,
        /// A listed issue this one is not the same as, and why: `"N: why"`, once for each issue `maybe_duplicate` listed. Kept on the new issue as one comment, a line `distinct from <checkout>#N: <why>` for each, in the order given, by its filer (`owner` here; `worker <id>` from `worker file`, after its `filed by worker <id>, working <checkout>#N`), before any other comment: a program reading `issue show` tells these filing notes from later comments by that form. In it `<checkout>` is the checkout filed on (`checkout add` says what a name holds), `N` the number given, in decimal (a `#` before it dropped), `<why>` all after the first `:`, trimmed at both ends, line breaks inside it kept; refused without a number or a why.
        #[arg(long, value_name = "N: WHY", verbatim_doc_comment)]
        distinct_from: Vec<Distinct>,
        /// Why it is apart from an issue of its checkout it waits for that no worker has started: `parallel`, `sooner` or `must` (One change, one issue, above) and a sentence, kept on the issue as a comment, `apart from what it waits for, <reason>: <sentence>` (`<reason>` exactly one of the three, `<sentence>` all after the first `:`, trimmed, never empty), by its filer as `--distinct-from`'s, right after them and before any other comment (from `issue block --apart`, the owner's, after the comments it has). The answer to `not_apart`.
        #[arg(long, value_name = "REASON: WHY", requires = "blocked_by", verbatim_doc_comment)]
        apart: Option<Apart>,
        /// The goal it is filed for, by its number (`goal list`): it is put in it.
        #[arg(long, value_name = "N", verbatim_doc_comment)]
        goal: Option<u64>,
        /// What the owner will see once it is done, in a line in their language, as for `goal put`.
        #[arg(long, value_name = "LINE", requires = "goal", help_heading = agent_help::FIELDS, verbatim_doc_comment)]
        sees: Option<String>,
    },
    /// Files the mutants issue of the range a checkout promoted without one, slimfit's listing of it having failed: the range doctor's finding `listing:<checkout>` names, which is gone once this answers. Answers the issue as `issue show` does. Make slimfit work on this host first, as the finding's fix says: the issue's worker runs it.
    ///
    /// The issue is the one the promotion would have filed (its title, its steps, its start ahead of the ordinary ones and past its checkout's cap), but no promotion waits for it. A later promotion files its own for its own range, this one open or not.
    ///
    /// Refused `no_range` while no such finding stands (the range has its issue, or a later listing succeeded), so a second run files no second issue; `not_held` where the checkout's `slimfit.toml` at the range's tip reads no `[check] mutants_target`.
    #[command(verbatim_doc_comment)]
    AddMutants { checkout: String },
    /// Answers the open issues (with `--closed`, the closed too), of one checkout or, with none named, of every checkout, by checkout then number: what every checkout is doing and waiting on, in one call. Each row answers `issue show --brief`'s fields (among them `goal`, the goal it is of, and `waits`, only those not met; `issue show` answers them all), and `ready_at` (ms: filed, or readied from waiting for a person) and `ahead` (it starts before the ordinary ones, behind the urgent: a promotion's mutants issue, or one filed `issue add --ahead`). Its `status` (as `issue show`'s, with or without `--brief`) says what it is doing now: `ready` (no live worker holds it; it starts when what it waits for is met), `working` (a live worker is on it, waiting for the watch among it), `landing` (its worker ran `done`: its landing waits in line or its gate runs), `parked` (its worker is parked, behind what the issue waits for or until its engine's limit resets), `waiting_for_human` (it waits for the owner's answer: `issue ready` or `issue close`), `closed` (landed, or closed with its `reason`). An array, it answers no cursor: to follow on from it, take `changes --limit 0`'s `cursor` first, then list, then `changes --since` that cursor: a change may be seen twice, never missed.
    #[command(verbatim_doc_comment)]
    List {
        checkout: Option<String>,
        #[arg(long)]
        closed: bool,
    },
    /// Answers one issue, with `waits`, each thing it waits for (`on`), why (a block made before whys were asked for: "(no reason given)"; its time: null) and how it was met (`met`, null while it is not); with its comments: what the owner, its workers, the watch and factorium said about it, each with who and when (ms) and its `conversation` (below); the `role` its worker starts with and `role_from`, whose it is: `issue` (the issue names it) or `checkout` (its checkout's default), both null with no role; the `account` it names; `goal`, the goal it is of (`goal`, its number; `name`; `sees`, what the owner will see once this issue is done), null: none; and `spent`, what it took: each attempt's time from start to end (a live one's, to now) in ms, and the tokens its session spent (`null`: its harness's files do not say), with their sums. With `--steps`, each attempt answers too `steps`: where its time went, each step with its start and end in ms (null: still open). `heavy`: each heavy command it ran, `asked_at`, `started_at` (the queue granted it), `ended_at`, `queued_ms` and `ran_ms` apart, `held`: ms of its wait by the kind of reason the queue held it (`behind` another in its line, `resource` all held, `down`, `window`, `stale` rules, `room`: its cost and that of those started since the reading past what `cpu_busy_max` leaves free, `cpu` past `cpu_busy_max`, `memory`, `disk`; from the first reason kept; none for a run before reasons were kept), `outcome` (`green`, `red`, `timed_out`; null: a hold, or one that has not ended), and the host's reading as the queue read it (`load`, the load average in % of the cores; `cpu_busy`, %) at its start (`start_load`, with `waited_out` as doctor's `heavy` has it) and at its end (`end_load`). `landings`: each `done`, its `asked_at`, each check that its branch merges while it waited its turn (`checked`), each fast gate on its merge (`gates`, as `heavy`: asked at its turn in the line), `ended_at`, `outcome` (`landed`, `red`, or the status it left landing for), and on a red its `kind` (`no_merge`, `gate_red`, `past_limit`, `regenerated`: red on a merge that took proving's copy of regenerated records), the `files` it names (those that conflict, or the records taken) and `told`, the message that told it, with when it reached the session (`reached_at`). `waits`: each wait it declared (`worker waiting`); `parks`: each park, behind what its issue waits for or on its engine's limit, with why. `messages`: each message passed to its session, by its number in `outbox --worker <id>`, which holds its text. Every form answers `cursor` too, the log's position before it read: `changes --since` it misses no change after the read.
    ///
    /// A comment's `conversation` is the agent conversation the owner's command that wrote it ran in, `engine` and `id`, while `by` stays `owner`: an agent wrote it, working for the owner. It is read from the command's environment: `CODEX_THREAD_ID` (`codex`), `CLAUDE_CODE_SESSION_ID` (`claude-code`) or `ANTIGRAVITY_CONVERSATION_ID` (`agy`); where an engine was started from another's tool and several are set, agy's is taken first, then codex's, then claude-code's. `null` on an owner's comment: not known to be an agent's, so to be read as a person's (written outside a conversation, on Feishu, or before this was kept). On a comment by a worker, the watch or factorium it is always null: `by` says who.
    ///
    /// Which version holds the work of a landed issue: its `reason` is `landed as <commit>`; in its checkout's repo (`path` in `checkout list`), after `git fetch --tags`, `git tag --contains <commit> --sort=v:refname | head -1` is the first version cut with it, and nothing printed means none is cut yet. `brew list --versions <formula>` says which version this host has installed.
    #[command(verbatim_doc_comment)]
    Show {
        checkout: String,
        number: u64,
        #[arg(long)]
        steps: bool,
        /// Answers only where it stands: `checkout`, `number`, `title`, `status`, `urgent`, `ahead`, `reason`, `worker`, as the full answer has them; `doing`, its live worker's `status` (`working`, `landing`, `waiting`…), `why` and `since` (ms: when that status last changed, not the worker's start), or null; `waits`, only those not met, each `on` and `why`; `comments`, only the last, its `text` cut to its first 300 characters (then `cut`: true); and `spent`, its `ms` alone. No body, no steps. `issue list` answers each row with these fields too.
        #[arg(long, conflicts_with = "steps", verbatim_doc_comment)]
        brief: bool,
    },
    /// Waits until each issue named has ended, then answers: it landed, it closed, or (`--until any`, the default) it waits for a person; or until `--timeout`. Reads each issue once, then follows the log of changes from the cursor taken before that read as `changes --follow` does, reading an issue again only when a change of it comes; no other work. Answers `outcome` and `code` (its exit code), and `issues`: each one's `checkout`, `number`, `title`, `status`, `reason` (why it closed, or why it waits for a person), `commit` (the commit it landed as; null: it did not land) and `outcome`: `landed` (exit 0), `closed` without landing (3), `waiting_for_human` (4), or `timeout` (5: it had not ended then; its status is as it was). With several issues it ends once all have, and `outcome` and `code` are the last of theirs in that order. One that has ended already answers at once; one not there is refused (`no_issue`).
    #[command(verbatim_doc_comment)]
    Wait {
        checkout: String,
        #[arg(required = true)]
        numbers: Vec<u64>,
        /// `any`: it lands, closes or waits for a person. `closed`: it lands or closes; a wait for a person is waited past (a closed issue never opens again, so this is also "until it lands").
        #[arg(long, default_value = "any", value_parser = until(), verbatim_doc_comment)]
        until: Until,
        /// Ends the wait then, answering each issue as it is: `45m`, `2h`.
        #[arg(long, value_name = "DURATION", value_parser = when::duration_ms, verbatim_doc_comment)]
        timeout: Option<i64>,
    },
    /// Changes an issue's title, body, role or urgent mark. A live worker on it gets the edit at once: its brief is rewritten to the title and body as they are now, and a body changed is typed at its session as a comment is, telling it to read its brief again (a waiting worker's brief is rewritten, and it is not typed at). The answer's `delivery` says how a changed body reached it (`brief`: only its brief), `undelivered` why it did not. Refused, changing nothing of what it names: a title or body that the edit leaves empty or only whitespace (`no_title`, `no_body`), a role that is not a directory named by its absolute path (`no_role`).
    #[command(verbatim_doc_comment)]
    Edit {
        checkout: String,
        number: u64,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        body: Option<String>,
        /// Reads the body from this file; `-` reads stdin.
        #[arg(long, conflicts_with = "body", verbatim_doc_comment)]
        body_file: Option<PathBuf>,
        /// Names the role its workers play from now, checked as at `issue add --role`; a live worker keeps the role it started with. The change is kept as a comment on the issue.
        #[arg(long, value_name = "DIR", conflicts_with = "no_role", verbatim_doc_comment)]
        role: Option<String>,
        /// Takes its role away: its workers start from now with none.
        #[arg(long, verbatim_doc_comment)]
        no_role: bool,
        /// Marks it urgent, the owner's mark (`worker file` cannot set it); a live worker's heavy commands and landing go ahead from their next ask. Once nothing blocks it, it starts before every other ready issue, on the first tick the memory and disk floors allow; its worker's heavy commands and its landing's gate go ahead of other workers' and programs' waiting entries, behind a line move past its bound; and its landing takes the next turn of its checkout's line. Among urgent issues the ordinary order holds. Blocks still hold it. From its first worker's start until it closes or `--no-urgent`, it halts the host for its heavy commands: a worker's or program's heavy command not urgent that runs is cut short once an urgent one waits with no room for a resource it holds (the host's reading finds no room, or a named resource's slots are all held: `ended: it was cut short: an urgent issue's command waits with no room for it`); with room the urgent one starts next and nothing is cut short; a `worker hold` is not cut short. The halt holds no command back: while no urgent one waits (its worker reading, writing code, or running a command of its own), heavy commands not urgent start by the ordinary order and room, and one waits `behind `fast gate of web#3`, an urgent issue's` only while an urgent one is next ahead of it. Line moves are not halted: other landings, promotions and cuts, on every checkout, go on through the queue as usual and are never cut short by it, since a line move delivers work already done and its gate is short; the urgent issue's own heavy commands still go ahead of a landing's waiting gate. The halt holds no worker's start: an issue not urgent starts as admission and the order allow at any other time, after the urgent ones, since holding starts kept every other checkout from work it could do without the CPU (reading, writing code, waiting its turn in the queue), while the queue already keeps the CPU for the urgent issue. doctor shows the halt as a finding naming the urgent issues. `issue list`, `issue show`, `workers` and doctor's `landing` and `heavy` show `urgent: true`; a tick's start or landing that went ahead for it says so (`urgent`). The mark stays once it closes.
        #[arg(long, conflicts_with = "no_urgent", verbatim_doc_comment)]
        urgent: bool,
        /// Takes the urgent mark away: it goes back to the ordinary order.
        #[arg(long, verbatim_doc_comment)]
        no_urgent: bool,
    },
    /// Closes an issue; a worker on it ends. Answers the issue as `issue show` does; where its attempt's worktree was removed, with `discarded`, that worktree, and `abandoned`, the branch its work is kept on.
    #[command(verbatim_doc_comment)]
    Close {
        checkout: String,
        number: u64,
        #[arg(long, default_value = "closed by hand")]
        reason: String,
    },
    /// Leaves an issue to a person, for a decision only a person can make: only `issue ready` moves it again. A worker on it ends, keeping its worktree. Answers the issue as `issue show` does.
    #[command(verbatim_doc_comment)]
    WaitForHuman {
        checkout: String,
        number: u64,
        #[arg(long)]
        why: String,
    },
    /// Readies an issue that waits for a person. Answers the issue as `issue show` does.
    #[command(verbatim_doc_comment)]
    Ready { checkout: String, number: u64 },
    /// Moves an issue to another host's factorium, the first of three commands joined by a pipe of your choosing; factorium carries no transport:
    ///
    ///   factorium issue move <checkout> <n> | ssh other factorium issue take - | factorium issue moved <checkout> <n> -
    ///
    /// (`ssh other` is one pipe; a file carried by hand is another.) Its worker here ends, its worktree kept, and it waits for a person here (why: it is being moved); what that worktree holds that origin does not (its commits, and its changes not committed as one commit on top) is pushed to origin's `factorium/move/<checkout>-<n>`. Prints one JSON object, for `issue take`: `"kind": "factorium.moved"` and its format's `version` (`agent-cli help compose`), where it came from (`from`, `<host> <checkout>#<n>`), the checkout's name and origin, title, body (its body, where it came from, the branch to merge first, its comments with who and when; its role, account and blockers, this host's, are named, not carried), comments (`text`, `by`, `at`), why it waited for a person (`waited`, null if it did not), and the branch and commit. Changes nothing else here. A step that fails answers what was done before it. Until `issue moved` closes it, it waits here, and `issue ready` takes it back up.
    ///
    /// The two hosts may run other versions of factorium. One whose `factorium.moved` or `factorium.taken` format is of another version refuses the other's answer (`unknown_version`), filing or closing nothing: bring both hosts to one version of factorium, then run the pipe again.
    #[command(verbatim_doc_comment)]
    Move { checkout: String, number: u64 },
    /// Files, on this host, an issue another host's `issue move` printed, read from the file `ANSWER`, or from stdin for `-` (the default); the middle of the pipe:
    ///
    ///   factorium issue move <checkout> <n> | ssh other factorium issue take - | factorium issue moved <checkout> <n> -
    ///
    /// Refused, filing nothing: `bad_input` for what is not one JSON object, `unknown_kind` for an answer that is not move's `factorium.moved`, `unknown_version` for one of another format version (the other host runs another version of factorium), `unknown_field` for a field move's answer has not, `bad_move` when the move printed a refusal, `no_checkout` when no checkout of its name is on this host's list, `other_origin` when that checkout's origin is not the same repo (the same host and path, whatever the scheme or user). Else filed: waiting for a person, its why naming where it waited and why, when it waited there, so no worker here takes it before a person decides; ready otherwise. A second take of the same `<host> <checkout>#<n>` answers the issue already filed and files none. Answers `"kind": "factorium.taken"`, its `version`, `moved_to` (`<this host> <checkout>#<m>`), `number`, `from`, the branch and commit, and the issue, for `issue moved`.
    #[command(verbatim_doc_comment)]
    Take {
        #[arg(default_value = "-")]
        answer: PathBuf,
    },
    /// Closes, as moved, an issue that `issue take` filed on another host, its answer read from the file `ANSWER`, or from stdin for `-` (the default); the end of the pipe:
    ///
    ///   factorium issue move <checkout> <n> | ssh other factorium issue take - | factorium issue moved <checkout> <n> -
    ///
    /// Notes "Moved to …" (the issue there and the branch its work is on) and closes it here. Refused, changing nothing: `bad_input`, `unknown_kind`, `unknown_version` or `unknown_field` for what is not take's `factorium.taken` answer of this version (an empty stdin among it), `not_taken` when take printed a refusal, `other_issue` for take's answer for another issue. It stays waiting here then, its worktree kept, and `issue ready` takes it back up (or run the pipe again: take files it once).
    #[command(verbatim_doc_comment)]
    Moved {
        checkout: String,
        number: u64,
        #[arg(default_value = "-")]
        answer: PathBuf,
    },
    /// Starts an issue over: removes the worktree its last attempt kept, so the next start begins from proving; the old branch is kept as `<branch>-abandoned` and named in a comment with the why. Refused while a worker is on it (leave it to a person first); ready or waiting for a person stays as it is. Answers the issue as `issue show` does, with `discarded`, the worktree removed, and `abandoned`, the branch kept; with nothing kept, `discarded` false and `said` saying so.
    #[command(verbatim_doc_comment)]
    StartOver {
        checkout: String,
        number: u64,
        #[arg(long)]
        why: String,
    },
    /// Adds a comment: it reaches the live worker on the issue at once (typed at its session, or in its brief not yet handed; a waiting worker's through its watch episode, and typed with the line that sends it back to work), never stopping its running turn, and the next worker's brief carries it. Answers `delivery`: `submitted`, `queued` or `missed` (typed at its session), `brief`, `watch`, `starting` (its worker is starting: in its brief, or typed once it is up), `shown` (by its `worker done`, refused), or `none` (no worker, or delivery failed: `undelivered` says why).
    ///
    /// A worker cannot hand in past it: `worker done` is refused, showing it, while the worker has not seen it.
    ///
    /// It is the owner's comment (`by: owner`), but the watch's (`by: watch`) when the watch's session runs it: a Decided record the watch writes for the owner stays the watch's, and doctor's `decided` lists it all the same.
    #[command(verbatim_doc_comment)]
    Comment {
        checkout: String,
        number: u64,
        text: String,
        /// Only where work can still take it, for a caller that files a new issue otherwise: refused, recording no comment, when the issue is landing or finishing (`landing`), closed (`closed`) or waiting for a person (`waiting_for_human`). Taken when it is ready (the next brief carries it), working or parked, and again once a red landing gave it back to its worker. A comment taken and a `worker done` at the same moment never pass each other: one of the two is refused.
        #[arg(long, verbatim_doc_comment)]
        unless_landing: bool,
    },
    /// Makes an issue wait for another, of its checkout or of another, for `--why`, or until a time (`--undo`: stop). Its worker is parked: once idle (waiting, in a wait it declared, or at its prompt with its turn ended), back to work as soon as all it waits for is met, or once its last block is undone (it waits for nothing then). Refused `not_apart`, as `issue add` is, for an issue of its own checkout no worker has started that it does not wait for yet: put the two in one, or give `--apart`. Answers the issue as `issue show` does.
    #[command(group = clap::ArgGroup::new("what").required(true).args(["by", "until"]), verbatim_doc_comment)]
    Block {
        checkout: String,
        number: u64,
        /// `N` of its checkout, `<checkout>#N` or `<checkout>#N@cut`, as for `issue add`.
        #[arg(long, alias = "blocked-by", value_name = "[CHECKOUT#]N[@cut]", verbatim_doc_comment)]
        by: Option<Blocker>,
        /// Why it waits for `--by`, required with it unless `--undo`, as for `issue add`: blocking it again with another why replaces it.
        #[arg(long, requires = "by", verbatim_doc_comment)]
        why: Option<String>,
        /// No worker takes it before this time, as for `issue add --not-before`; it replaces the time it waited for. With `--undo`, give no time: it waits for none.
        #[arg(long, value_name = "TIME", num_args = 0..=1, value_parser = when::parse, verbatim_doc_comment)]
        until: Option<Option<i64>>,
        /// Why it is apart from an unstarted `--by` of its checkout, as for `issue add`.
        #[arg(long, value_name = "REASON: WHY", requires = "by", conflicts_with = "undo", verbatim_doc_comment)]
        apart: Option<Apart>,
        #[arg(long)]
        undo: bool,
    },
}

#[derive(Subcommand)]
pub enum KitCmd {
    /// Answers the kit: `{"pins": {"<checkout>": "<engine>"}}`. Each engine's command is stablehand's (`stablehand command show`).
    #[command(verbatim_doc_comment)]
    Show,
    /// Pins a checkout to one engine (`--harness`), or unpins it: its starts ask stablehand's pick of that engine alone (`--engine`). Answers the kit as `kit show` does.
    #[command(verbatim_doc_comment)]
    Pin {
        checkout: String,
        #[arg(long)]
        harness: Option<String>,
    },
}

/// What `worker file` says of the goal its issue is of.
#[derive(clap::Args)]
pub struct ShareArgs {
    /// What it is to the goal your issue is of, required while it is of one (`issue show`'s `goal`): `part`, work that goal needs before the owner has what they asked for, put in it; or `beside`, anything else, such as a defect met on the way. The answer to `part_unsaid`, which names the goal and the owner's words.
    #[arg(long, help_heading = agent_help::FIELDS, value_name = "part|beside", value_parser = ["part", "beside"], verbatim_doc_comment)]
    goal: Option<String>,
    /// With `--goal part`: what the owner will see once it is done, in a line in their language.
    #[arg(long, help_heading = agent_help::FIELDS, value_name = "LINE", requires = "goal", verbatim_doc_comment)]
    sees: Option<String>,
}

impl ShareArgs {
    fn share(self) -> Option<Share> {
        self.goal.map(|g| if g == "part" { Share::Part(self.sees) } else { Share::Beside })
    }
}

#[derive(Subcommand)]
pub enum WorkerCmd {
    /// Runs the repo's fast gate on your worktree through the queue, unless it can reuse a recorded green.
    ///
    /// If your worktree is clean and this checkout already has a green fast gate recorded for the tree at `HEAD`, the answer says `green: true`, `recorded: true` and `ran: false`. The gate did not run again. For a dirty worktree, factorium neither reuses nor records a result.
    ///
    /// When the gate runs, the answer omits `ran` and includes `took_ms`, `tail`, `timed_out` and `load`, the host's readings at the start and end (`start_load`, `end_load` and `waited_out`), as `issue show --steps` has them.
    ///
    /// Neither `worker gate` nor `worker exclusive` automatically reports leftovers, even when the command runs. Silence on the issue does not prove cleanup. To verify it, compare snapshots of your entries in `/private/tmp` (`/tmp` off macOS) before and after a fresh run. See `factorium doctor --help` for which runs are measured.
    ///
    /// The gate is `fast` of the `[gate]` in your worktree's factorium.toml, ended and red past its `fast_limit`: each key, and how its environment differs from the landing's, is in [`factorium help factorium-toml`](help:factorium-toml).
    #[command(verbatim_doc_comment)]
    Gate,
    /// Asks to land your branch. Then stop: you are told if it is red.
    ///
    /// Before it, commit your work, with the records the gate asks of the change (a baseline, a ratchet), and run the checks of what you touched: the gate's steps that are cheap and cover the whole repo (format, lint), and the tests of the packages you changed, heavy ones through `factorium worker exclusive -- <command>`. Leave the rest, builds and anything slow, to the landing.
    ///
    /// The landing merges your branch onto the proving branch and runs the repo's fast gate (`[gate] fast`, [`factorium help factorium-toml`](help:factorium-toml)) on the merge: the one full gate of your change. A whole run of your own is on a base proving has usually moved past by then, so it proves nothing the landing does not prove again: `factorium worker gate` is allowed, never required. On a red, fix your branch and run done again.
    ///
    /// Refused (`waiting`) while you wait for the watch on your work (you escalated, your landing was red twice, a word for you did not reach you), with `--no-landing` too: the watch is told at once, as a round of its own. Stop then; the watch answers in this terminal and sets you working, and you run done again. To tell it more, `worker escalate`. A wait your done itself disproves does not refuse it, and ends: one factorium set from watching your session (hung, silent, hot, your harness stopped or not up), or your engine's limit (`unbooked` in the answer: why stablehand could not be told it is over).
    ///
    /// Refused (`unseen_comments`), with `--no-landing` too, while your issue has a comment for you that you have not seen (the owner's, the watch's; never your own): the refusal holds their texts. Act on them, then run done again: what it showed counts as seen.
    ///
    /// Refused (`growth_unrecorded`), before a landing is queued, where your worktree keeps `slimfit.toml` and slimfit (`slimfit check --growth`, against origin's proving: read from git, seconds) says your change adds more source lines net than its `growth_allowance` with no complete growth record: the gate's `check` would fail on `unrecorded_growth`. The refusal names the lines, the allowance and slimfit's fix: have the growth judged (`factorium worker review-growth`), write the record (`slimfit record-growth`), commit it, and run done again. Where slimfit cannot answer, the landing is queued as before, the answer's `growth_unchecked` says why, and the gate holds it.
    #[command(verbatim_doc_comment)]
    Done {
        /// Finishes without a landing, for an issue whose work changes no code (a publish, an upload, a measurement): your issue closes with this evidence (what you did, how you verified it) as its reason, no gate runs, and your session ends. Refused (`has_commits`) while your branch has commits of its own, on neither origin's proving nor its base branch: those land. Commits of those two you merged, as a message told you to, are not your own.
        #[arg(long, value_name = "EVIDENCE", verbatim_doc_comment)]
        no_landing: Option<String>,
    },
    /// Hands you to the watch with what you need, kept as a comment on your issue. Then stop. Answers `escalated` true and `said`, what to do now.
    ///
    /// Refused (`unread_comments`), keeping nothing and calling no one, while a comment on your issue (the owner's, the watch's) was delivered to you, typed or queued, after your current turn began (when your session does not say, after the last of your comments, escalations or waits on your issue and the message that started a turn): the refusal quotes each in full. Read them; escalate again only if they do not settle your question. What it quoted counts as read: the next escalate, with no newer comment, goes through.
    #[command(verbatim_doc_comment)]
    Escalate { why: String },
    /// Adds a comment to your issue, as yours: for records (measurements, what you found). It changes nothing else and calls no one; to ask for a decision, escalate. Answers `commented` true, with the `checkout` and `number` of your issue.
    #[command(verbatim_doc_comment)]
    Comment {
        /// The comment; without it, it is read from stdin.
        #[arg(long, verbatim_doc_comment)]
        text: Option<String>,
    },
    /// Says you wait on a long command of your own (a background download), kept as a comment on your issue: you are not found silent until `--until` from now (held to 2h). Past it you are, with what you said. Answers `waiting`, what you wait for, `until` (ms since the epoch), `minutes` and `said`.
    #[command(verbatim_doc_comment)]
    Waiting {
        /// What you wait for.
        #[arg(long, verbatim_doc_comment)]
        why: String,
        /// How long: `90s`, `45m`, `2h`; a bare number is minutes.
        #[arg(long, value_parser = when::duration_ms, verbatim_doc_comment)]
        until: i64,
    },
    /// Files an issue your issue asks for (a follow-up), as `issue add` does and by the rules its `--help` gives (read them first: `factorium issue add --help`), on any checkout on the list; your issue keeps the record ("filed <checkout>#<n>") and the filed one names you. Answers it, with the blocks it got. On your own checkout it also waits for your issue to land, unless `--independent`, or a `--blocked-by` names your issue: that wait is kept as given (`<checkout>#N@cut` waits for its cut, for its `--why`). An issue that needs the owner's decision is escalated instead. Refused, as at `issue add`: a title or body empty or only whitespace (`no_title`, `no_body`). Refused `no_checkout` for a checkout not on this host's list, filing nothing: factorium carries no issue to another host, so its message says to `worker escalate` it instead, naming the checkout, the issue's title and what was seen and what to do (for a gap in a tool's help: what you needed, the help you read and where in its source you found it), and the watch carries it on.
    ///
    /// Before it files, it looks for the defect filed already: while the checkout holds open issues other workers filed in the last `duplicate_window` (a setting, 6 h; not those filed from your own issue), it is refused `maybe_duplicate`, listing each (number, title, when and from which issue, its first lines) in its message as `issue add --help` gives the line, so a program reads the listed numbers there. Answer it one of two ways. The same defect: run the same command with `--same-as N`; nothing is filed, your issue waits for that one to land (you are parked once idle), and your title and body are added to it as a comment, "also seen at <your issue>: …". A different one: run it again with `--distinct-from "N: why"` for each listed issue; it files as before, and the whys are kept on the new issue.
    #[command(verbatim_doc_comment)]
    File {
        checkout: String,
        title: String,
        /// Reads the body from this file; `-` reads stdin.
        #[arg(long, verbatim_doc_comment)]
        body_file: PathBuf,
        /// An issue it waits for, repeat for each, as for `issue add`.
        #[arg(long = "blocked-by", value_name = "[CHECKOUT#]N[@cut]", verbatim_doc_comment)]
        blocked_by: Vec<Blocker>,
        /// Why it waits for the `--blocked-by` before it, one after each, as for `issue add`. The wait for your own issue says why on its own.
        #[arg(long, requires = "blocked_by", verbatim_doc_comment)]
        why: Vec<String>,
        /// Where each `--why` stands: how many `--blocked-by` come before it.
        #[arg(skip)]
        after: Vec<usize>,
        /// No worker takes it before this time, as for `issue add`.
        #[arg(long, value_name = "TIME", value_parser = when::parse, verbatim_doc_comment)]
        not_before: Option<i64>,
        /// On your own checkout, does not wait for your issue: for a follow-up that does not need your change.
        #[arg(long, verbatim_doc_comment)]
        independent: bool,
        /// Files nothing: your issue waits for issue N of the checkout, an open issue of the same defect, and your title and body are added to it as a comment. The answer to `maybe_duplicate`.
        #[arg(long, value_name = "N", conflicts_with_all = ["blocked_by", "independent", "distinct_from", "not_before"], verbatim_doc_comment)]
        same_as: Option<u64>,
        /// A listed issue yours is not the same as, and why: `"N: why"`, once for each issue `maybe_duplicate` listed. Kept on the new issue, in the form `issue add --help` gives.
        #[arg(long, value_name = "N: WHY", verbatim_doc_comment)]
        distinct_from: Vec<Distinct>,
        /// Files nothing: your title and body are put in issue N of the checkout, which no worker has started, as a comment its worker's brief carries. Refused `started` once one has. The answer to `not_apart` when it is one change with that issue.
        #[arg(long, value_name = "N", conflicts_with_all = ["blocked_by", "independent", "distinct_from", "not_before", "same_as", "apart"], verbatim_doc_comment)]
        into: Option<u64>,
        /// Why it is apart from an unstarted issue of its checkout it waits for, as for `issue add`. The other answer to `not_apart`.
        #[arg(long, value_name = "REASON: WHY", requires = "blocked_by", verbatim_doc_comment)]
        apart: Option<Apart>,
        #[command(flatten)]
        share: Box<ShareArgs>,
    },
    /// Has a second agent, a fresh session factorium starts, pick your change's mutants from slimfit's candidates, given slimfit's goal (`slimfit help picker`), slimfit's listing in compact JSON, and your diff (past 120000 bytes, or past what room a 170000-byte question leaves beside the rest, its largest files are only named, those with candidates last). Answers the picks, or why none, by whom, and the commands that run and record them.
    ///
    /// A pick of a name slimfit does not list is dropped, and the listed picks kept: the answer's `unlisted` names those dropped, and so does the issue's line. A pick list of none listed is not taken. Neither is a none whose why says the picker's input was missing (truncated, cut off, not provided…): it judged no candidate. An answer not taken is asked once more of the same session, then of the next harness, as an answer of no JSON is.
    #[command(verbatim_doc_comment)]
    PickMutants {
        /// Takes the change against this ref, as `slimfit check --target` does: everything your HEAD adds since its merge base with it, its diff and its candidates; the commands answered take it too. A promotion's mutants issue names it: the range's base.
        #[arg(long, value_name = "REF", verbatim_doc_comment)]
        target: Option<String>,
    },
    /// Has a second agent, a fresh session factorium starts, judge whether your change could be smaller, given slimfit's goal (`slimfit help reviewer`) and your diff (past 120000 bytes, or past what room a 170000-byte question leaves, its largest files are only named). Answers its verdict (`as_is` with why, or `cut`), by whom, and the command that writes the growth record.
    #[command(verbatim_doc_comment)]
    ReviewGrowth,
    /// Runs a heavy command once the machine has room, after those queued before it, at a gate's priority. Answers `ok`, `code`, `took_ms`, `tail` and `load`, and exits with its exit code, but 1 when `ok` is false and its code is 0 or none: read `ok`, it alone says the command ran to its end and passed. The command's `TMPDIR` is its own, removed once it ends, so a lock a tool keeps there (SwiftPM's) holds off no other run: a path two runs may build in needs a lock of its own ([`factorium help factorium-toml`](help:factorium-toml)).
    ///
    /// `brew upgrade <formula>…`, with no option and no `--resource`, is not queued when each formula is installed and none is outdated (`brew outdated`, which updates the taps when due): it answers at once, `ok`, its `tail` saying there is nothing to upgrade. Any other brew command waits its turn.
    ///
    /// It may be cut short. While an urgent issue's command waits with no room for a resource yours holds (the host's reading finds no room, or a named resource's slots are all held), yours, not urgent, is ended (TERM, then KILL 2 s later), at any point of its run: `ok: false`, `code` null (a signal ended it) or what it exited with, and `tail` ending `ended: it was cut short: an urgent issue's command waits with no room for it`. With room for the urgent one, or none waiting, nothing is cut short; an urgent issue's own commands, a line move's, and a `worker hold` never are. No flag keeps the run: run it again, it queues as usual and starts once the urgent one has room (`doctor` names the urgent issues halting the host).
    ///
    /// It is ended the same way in three more cases: holding `host` past `hold_bound` while another waits for the host, its `tail` ending `ended: it held others up past the hold bound of <n>s`; running past four times `hold_bound`, which its `tail` does not say (compare `took_ms`); and unqueued (`factorium unqueue`), when the answer is refused `unqueued`, with its tail. To end a run factorium signals only the processes of that run's own session, never one it did not start.
    ///
    /// Killing the process that waits for it (this `factorium`) ends the command too, with every process it started, but only once factorium finds that process dead (its next tick, or another's ask of the queue), and nothing answers how it ran: to stop one, run `factorium unqueue <entry>` (its id, as `doctor`'s `heavy` lists it), which ends it at once. Never wrap it in `timeout`: the limit counts the time in the queue too, and ends the command unfinished.
    ///
    /// A resource is a named thing with a capacity rule, each with its own queue: `host`, the machine's load (the room rule: what is above), and those the owner declares in the host's settings (a device, a build host: `slots`, how many hold it at once). With `--resource` (repeat it), it holds those while it runs, granted all at once or not at all, and not `host` unless named: it waits for them alone, and commands asking for others run beside it. Only a command holding `host` is ended by the hold bound. Use a resource for a device or a host, never `issue block` on another issue only because both use the same device: only your command waits, not your issue. `doctor` and `workers` show who holds each resource and who waits for it.
    #[command(verbatim_doc_comment)]
    Exclusive {
        /// Runs it at background priority instead: for work whose time no gate compares (a mutation run), so gates get the CPU first.
        #[arg(long, verbatim_doc_comment)]
        background: bool,
        /// A resource it holds while it runs, repeat for each: `host`, or one the host's settings declare (refused `unknown_resource` otherwise). None: `host`.
        #[arg(long = "resource", value_name = "NAME", verbatim_doc_comment)]
        resources: Vec<String>,
        #[arg(trailing_var_arg = true, required = true)]
        command: Vec<String>,
    },
    /// Holds named resources across several commands (a soak on a device), all at once, once each has a free slot: waits for them, and answers the hold. Each resource's queue starts the shortest declared hold first (a command, which declares none, is read as `hold_default`), so declare what you will take, not more; one waiting past `starve_bound` goes ahead of all others. Use this order, never `issue block` between issues that share a device. It stays yours after this answers, until `worker release` or your worker ends (factorium gives it back). It is never cut short before `--for`; past it, it is a finding for the watch. Your own `worker exclusive --resource` of a resource you hold runs inside your hold. Not `host`: the host is held by a command alone.
    #[command(verbatim_doc_comment)]
    Hold {
        /// The resources, as the host's settings declare them.
        #[arg(required = true, value_name = "NAME", verbatim_doc_comment)]
        resources: Vec<String>,
        /// How long you hold them: `90s`, `160m`, `2h`; a bare number is minutes.
        #[arg(long = "for", value_name = "DURATION", value_parser = when::duration_ms, verbatim_doc_comment)]
        hold_for: i64,
        /// When it may start, the host's local time: `22:00-07:00` (an overnight run on the charger). It joins the line only inside this window, every day; outside it, doctor shows it waiting for its window. Once started, it holds until released.
        #[arg(long, value_name = "HH:MM-HH:MM", value_parser = when::window, verbatim_doc_comment)]
        between: Option<(u32, u32)>,
    },
    /// Gives back your hold of a resource (`worker hold`). While your own commands still run inside it, it is releasing: it keeps its slot, starts none of yours anew inside it, and ends when the last of them ends; the answer's `waits_for` names them.
    #[command(verbatim_doc_comment)]
    Release {
        #[arg(value_name = "NAME")]
        resource: String,
    },
}

#[derive(Subcommand)]
pub enum HeavyCmd {
    /// Runs a heavy command once the machine has room, through the configured backend's `terminal run`, by the queue's rule, beside workers' and gates' (a line move past its bound, and a landing's fast gate, go ahead of it, as of a worker's), at a gate's priority. Answers `ok`, `code`, `took_ms`, `tail` and `load`, as `worker exclusive` does, and exits with its exit code. With `--resource`, it holds those resources instead, all at once, as `worker exclusive --resource` does. Its limit is four hold bounds (`hold_bound`), a minute at least. The command's `TMPDIR` is its own, removed once it ends, so a lock a tool keeps there (SwiftPM's) holds off no other run: a path two runs may build in needs a lock of its own ([`factorium help factorium-toml`](help:factorium-toml)).
    ///
    /// Killing the process that waits for it (this `factorium`) ends the command too, with every process it started, but only once factorium finds that process dead (its next tick, or another's ask of the queue), and nothing answers how it ran: to stop one, run `factorium unqueue <entry>` (its id, as `doctor`'s `heavy` lists it), which ends it at once.
    ///
    /// From inside a `[cut]` step (or any other line move's step), name the resource alone, never `host` (named, or by naming none): `factorium heavy run --resource ios-simulator -- <command>`. The move already holds `host` and runs on, and a `--resource` run waits only for a free slot of what it names. Asking for `host`, the step would wait for host room beside its own move's cost, and a move holding `host` while anything waits in host's queue past the hold bound is ended, so the step waits on its own cut. Its limit stays four hold bounds, not the cut's `limit`.
    #[command(verbatim_doc_comment)]
    Run {
        /// Runs it at background priority instead: gates get the CPU first.
        #[arg(long, verbatim_doc_comment)]
        background: bool,
        /// A resource it holds while it runs, repeat for each (none: `host`).
        #[arg(long = "resource", value_name = "NAME", verbatim_doc_comment)]
        resources: Vec<String>,
        #[arg(trailing_var_arg = true, required = true)]
        command: Vec<String>,
    },
    /// Answers the queue's depth: how many run and wait (`running`, `waiting`), each entry (a running one with `start_load` and `waited_out`, as doctor's `heavy`), and each resource.
    #[command(verbatim_doc_comment)]
    Depth,
}

#[derive(Subcommand)]
pub enum WatchCmd {
    /// Answers the round running now and every open episode.
    ///
    /// An episode is one finding of doctor's, by its key, while it stands: a look (every `look_every`) opens it, and the first look that no longer finds it closes it. A report ends the round, not the episode, and no command closes one: see to what the finding names. How long a finding stands is in `factorium doctor --help`.
    #[command(verbatim_doc_comment)]
    Next,
    /// Ends the round with what you found and did. Answers `reported`: the report kept, its `round`, `episode`, `text`, `human` and `at`.
    #[command(verbatim_doc_comment)]
    Report {
        #[arg(long)]
        text: String,
        /// What only the owner can do (spend money).
        #[arg(long, verbatim_doc_comment)]
        human: Option<String>,
    },
    /// Sends a waiting worker back to work, told `--text`, kept as a comment on its issue. The owner's comments made while it waited go with it. Answers `worker`, `resumed` and `delivery`, how the line reached it (`missed` saying why it did not). A worker parked on its engine's limit goes back to work if it ran a turn since or its screen shows no limit; else `resumed` is false and `delivery` `held`: nothing was typed, and the line is once the limit resets, at `until`; a worker whose session is gone answers `ended` true and its `issue`, started again.
    #[command(verbatim_doc_comment)]
    Restart {
        worker: Uuid,
        #[arg(long, default_value = "The watch looked at what stopped you; go on.")]
        text: String,
        /// First stops its running turn (a hung call), so it reads this now.
        #[arg(long, verbatim_doc_comment)]
        now: bool,
    },
    /// Types a line at a worker, kept as a comment on its issue; answers `submitted` (it started a turn) or `queued` (it waits behind the worker's running turn). To a waiting worker it is `restart`.
    #[command(verbatim_doc_comment)]
    Tell {
        worker: Uuid,
        text: String,
        /// First stops its running turn (a hung call), so it reads this now.
        #[arg(long, verbatim_doc_comment)]
        now: bool,
    },
}

impl Top {
    /// Whether it is `settings` with more than a setting's name, which
    /// [`Caller::may_run`] keeps from a worker. Each other flag of it needs `--resource`.
    pub fn sets(&self) -> bool {
        matches!(self, Top::Settings { value, resource, .. } if value.is_some() || resource.is_some())
    }

    /// Answers the command by its one [`App`] call, as `caller` runs it.
    /// `run` and `guard` are the process's own: `main.rs` answers them.
    pub async fn answer(self, app: &App, caller: &Caller) -> Answer {
        let worker_id = || caller.worker();
        match self {
            Top::Stop => app.stop().await,
            Top::Service(s) => match s {
                ServiceCmd::Install { session } => app.service_install(session),
                ServiceCmd::Remove => app.service_remove(),
                ServiceCmd::Show { session } => app.service_show(session),
            },
            Top::Checkout(c) => match c {
                CheckoutCmd::Add { name, path, base, proving, role } => {
                    app.checkout_add(&name, &path, &base, &proving, role.as_deref()).await
                }
                CheckoutCmd::Edit { name, role, no_role, idle, no_idle } => {
                    let role = (role.is_some() || no_role).then_some(role.as_deref());
                    app.checkout_edit(&name, role, (idle || no_idle).then_some(idle)).await
                }
                CheckoutCmd::Remove { name } => app.checkout_remove(&name).await,
                CheckoutCmd::List => app.checkout_list().await,
                CheckoutCmd::Show { name } => app.checkout_show(&name).await,
            },
            Top::Issue(i) => match i {
                IssueCmd::Add {
                    checkout,
                    title,
                    body_file,
                    waiting_for_human,
                    ahead,
                    why,
                    after,
                    blocked_by,
                    not_before,
                    role,
                    account,
                    model,
                    distinct_from,
                    apart,
                    goal,
                    sees,
                } => {
                    let body = body_text(None, body_file)?.unwrap_or_default();
                    let on = factorium_domain::issue::On { role, account, model };
                    let (mut blocked_by, why) = waits(blocked_by, why, &after, waiting_for_human)?;
                    blocked_by.extend(not_before.map(|at| Wait { by: Blocker::NotBefore(at), why: None }));
                    let open = factorium_domain::issue::Open {
                        checkout,
                        title,
                        body,
                        waiting_for_human,
                        ahead,
                        why,
                        blocked_by,
                        on,
                        ..Default::default()
                    };
                    app.issue_file(open, &distinct_from, apart.as_ref(), goal.map(|g| (g, sees))).await
                }
                IssueCmd::AddMutants { checkout } => app.issue_add_mutants(&checkout).await,
                IssueCmd::List { checkout, closed } => app.issue_list(checkout.as_deref(), closed).await,
                IssueCmd::Show { checkout, number, brief: true, .. } => {
                    app.read_whole(app.issue_show_brief(&checkout, number)).await
                }
                IssueCmd::Show { checkout, number, steps: false, .. } => {
                    app.read_whole(app.issue_show(&checkout, number)).await
                }
                IssueCmd::Show { checkout, number, steps: true, .. } => {
                    app.read_whole(app.issue_show_steps(&checkout, number)).await
                }
                IssueCmd::Wait { checkout, numbers, until, timeout } => {
                    app.issue_wait(&checkout, &numbers, until, timeout).await
                }
                IssueCmd::Edit { checkout, number, title, body, body_file, role, no_role, urgent, no_urgent } => {
                    let body = body_text(body, body_file)?;
                    let role = match role {
                        Some(role) => RoleEdit::Name(role),
                        None if no_role => RoleEdit::Remove,
                        None => RoleEdit::Keep,
                    };
                    let urgent = (urgent || no_urgent).then_some(urgent);
                    app.issue_edit(Edit { title, body, role, urgent, ..Edit::of(&checkout, number) }).await
                }
                IssueCmd::Close { checkout, number, reason } => app.issue_close(&checkout, number, &reason).await,
                IssueCmd::WaitForHuman { checkout, number, why } => {
                    app.issue_wait_for_human(&checkout, number, &why).await
                }
                IssueCmd::Ready { checkout, number } => app.issue_ready(&checkout, number).await,
                IssueCmd::Move { checkout, number } => app.issue_move(&checkout, number).await,
                IssueCmd::Take { answer } => app.issue_take(&given(answer)?).await,
                IssueCmd::Moved { checkout, number, answer } => {
                    app.issue_moved(&checkout, number, &given(answer)?).await
                }
                IssueCmd::StartOver { checkout, number, why } => app.issue_start_over(&checkout, number, &why).await,
                IssueCmd::Comment { checkout, number, text, unless_landing } => {
                    app.comment(&checkout, number, &text, unless_landing, caller.author()).await
                }
                IssueCmd::Block { checkout, number, by, why, until, apart, undo } => {
                    let by = match (by, until) {
                        (Some(by), _) => by,
                        (None, Some(Some(at))) => Blocker::NotBefore(at),
                        (None, _) if undo => Blocker::NotBefore(0),
                        (None, _) => return Err(Refusal::new("no_time", "name the time it waits until")),
                    };
                    if undo {
                        return app.issue_block(&checkout, number, by, None, true).await;
                    }
                    app.issue_block_apart(&checkout, number, by, why.as_deref(), apart.as_ref()).await
                }
            },
            Top::Moontractor(MoontractorCmd::Submit) => {
                let mut bytes = Vec::new();
                std::io::stdin()
                    .take(Briefing::INPUT_BYTES as u64 + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|_| Refusal::new("bad_briefing", "read one briefing from stdin"))?;
                app.moontractor_submit(&bytes).await
            }
            Top::Moontractor(MoontractorCmd::Receipt { key }) => app.moontractor_receipt(&key).await,
            Top::Goal(g) => match g {
                GoalCmd::Add { name, words, issues } => app.goal_add(&name, &words, &issues).await,
                GoalCmd::Edit { goal, name, words } => app.goal_edit(goal, name.as_deref(), words.as_deref()).await,
                GoalCmd::Put { goal, issues } => app.goal_put(goal, &issues).await,
                GoalCmd::Take { goal, issues } => app.goal_take(goal, &issues).await,
                GoalCmd::List { all } => app.goal_list(all.all).await,
                GoalCmd::Show { goal } => app.read_whole(app.goal_show(goal)).await,
                GoalCmd::Drop { goal, why } => app.goal_drop(goal, &why).await,
            },
            Top::Workers { all } => app.read_whole(app.workers(all.all)).await,
            Top::Outbox { worker } => app.outbox_of(worker).await,
            Top::Doctor => app.read_whole(app.diagnose(factorium::Audience::Operator { probe_daemon: true })).await,
            Top::Changes { since, kind, limit, follow: false } => {
                app.changes(since.as_deref(), kind.as_deref(), limit).await
            }
            Top::Changes { since, kind, follow: true, .. } => {
                app.follow(since.as_deref(), kind.as_deref(), emitted).await
            }
            Top::Decided { id: Some(id), overrule: Some(text), .. } => app.decided_overrule(&id, &text).await,
            Top::Decided { id, read, .. } => app.decided_view(read, id.as_deref()).await,
            Top::Discard { worktree } => app.discard_orphaned(&worktree).await,
            Top::Promote { checkout } => app.promote(&checkout).await,
            Top::Cut { checkout } => app.cut(&checkout).await,
            Top::Idle { checkout } => app.idle_now(&checkout).await,
            Top::Spent { checkout, numbers, since } => app.spent_of(checkout.as_deref(), numbers, since).await,
            Top::Unqueue { entry } => app.unqueue(entry).await,
            Top::Heavy(h) => match h {
                HeavyCmd::Run { background, resources, command } => {
                    let how = factorium::Exclusive { background, resources };
                    app.heavy_run_as(&here()?, &line(&command), how).await
                }
                HeavyCmd::Depth => app.heavy_depth().await,
            },
            Top::Hold { checkout, why, release, cuts, by } => {
                app.hold(&checkout, why.as_deref().filter(|_| !release), cuts, by).await
            }
            Top::Kit(k) => match k {
                KitCmd::Show => app.kit().await,
                KitCmd::Pin { checkout, harness } => app.kit_pin(&checkout, harness.as_deref()).await,
            },
            Top::Accounts => app.accounts().await,
            Top::Settings { resource: Some(resource), slots, note, probe, repair, remove, .. } => {
                let declared = slots.map(|slots| factorium_domain::settings::Resource { slots, note, probe, repair });
                app.resource_declare(&resource, declared, remove).await
            }
            Top::Settings { name, value, .. } => app.settings_set_given(name.as_deref(), value.as_deref()).await,
            Top::Worker(w) => match w {
                WorkerCmd::Gate => app.worker_gate(worker_id()?).await,
                WorkerCmd::Done { no_landing } => app.worker_done(worker_id()?, no_landing.as_deref()).await,
                WorkerCmd::PickMutants { target } => app.worker_pick_mutants(worker_id()?, target.as_deref()).await,
                WorkerCmd::ReviewGrowth => app.worker_review_growth(worker_id()?).await,
                WorkerCmd::Escalate { why } => app.worker_escalate(worker_id()?, &why).await,
                WorkerCmd::Comment { text } => {
                    let text = match text {
                        Some(t) => t,
                        None => given(PathBuf::from("-"))?,
                    };
                    app.worker_comment(worker_id()?, &text).await
                }
                WorkerCmd::Waiting { why, until } => app.worker_waiting(worker_id()?, &why, until).await,
                WorkerCmd::File {
                    checkout,
                    title,
                    body_file,
                    blocked_by,
                    why,
                    after,
                    not_before,
                    independent,
                    same_as,
                    distinct_from,
                    into,
                    apart,
                    share,
                } => {
                    let body = body_text(None, Some(body_file))?.unwrap_or_default();
                    if let Some(n) = same_as {
                        return app.worker_same_as(worker_id()?, &checkout, n, &title, &body).await;
                    }
                    if let Some(n) = into {
                        return app.worker_into(worker_id()?, &checkout, n, &title, &body).await;
                    }
                    let (mut blocked_by, _) = waits(blocked_by, why, &after, false)?;
                    blocked_by.extend(not_before.map(|at| Wait { by: Blocker::NotBefore(at), why: None }));
                    let goal = share.share();
                    let how = Filing {
                        blocked_by: &blocked_by,
                        independent,
                        distinct: &distinct_from,
                        apart: apart.as_ref(),
                        goal: goal.as_ref(),
                    };
                    app.worker_file(worker_id()?, &checkout, &title, &body, how).await
                }
                WorkerCmd::Exclusive { background, resources, command } => {
                    let (dir, line) = (here()?, line(&command));
                    let how = factorium::Exclusive { background, resources };
                    app.worker_exclusive_as(worker_id().ok(), &dir, &line, how).await
                }
                WorkerCmd::Hold { resources, hold_for, between } => {
                    app.worker_hold(worker_id()?, &resources, hold_for, between).await
                }
                WorkerCmd::Release { resource } => app.worker_release(worker_id()?, &resource).await,
            },
            Top::Watch(w) => match w {
                WatchCmd::Next => app.watch_next().await,
                WatchCmd::Report { text, human } => app.watch_report(&text, human.as_deref()).await,
                WatchCmd::Restart { worker, text, now } => app.watch_restart(worker, &text, now).await,
                WatchCmd::Tell { worker, text, now } => app.watch_tell(worker, &text, now).await,
            },
            Top::Run | Top::Guard { .. } | Top::Help { .. } => unreachable!("main.rs answers it"),
        }
    }
}

/// What `issue wait --until` reads: `any` or `closed`.
fn until() -> impl clap::builder::TypedValueParser<Value = Until> {
    use clap::builder::TypedValueParser;
    clap::builder::PossibleValuesParser::new(["any", "closed"])
        .map(|s| if s == "closed" { Until::Closed } else { Until::Any })
}

/// An issue's number, `12`, or a range of them, `198..222`, as its ends.
fn numbers(s: &str) -> Result<(u64, u64), String> {
    let n =
        |t: &str| t.trim().parse::<u64>().map_err(|_| format!("`{s}` is no issue number, nor a range as `198..222`"));
    let (from, to) = match s.split_once("..") {
        Some((from, to)) => (n(from)?, n(to)?),
        None => (n(s)?, n(s)?),
    };
    if from > to {
        return Err(format!("`{s}` is a range that ends before it starts: name it as `{to}..{from}`"));
    }
    Ok((from, to))
}

/// Each of `blocked_by` with the `--why` after it (`after`: how many stand
/// before each), and the person's, the one before them all. One `--why` with
/// one `--blocked-by` is both. A block left without one is the domain's to refuse.
fn waits(
    blocked_by: Vec<Blocker>,
    why: Vec<String>,
    after: &[usize],
    waiting_for_human: bool,
) -> Result<(Vec<Wait>, Option<String>), Refusal> {
    if let ([why], 0 | 1) = (&why[..], blocked_by.len()) {
        let waits = blocked_by.into_iter().map(|by| Wait { by, why: Some(why.clone()) }).collect();
        return Ok((waits, waiting_for_human.then_some(why.clone())));
    }
    let (mut person, mut of_block) = (None, vec![None; blocked_by.len()]);
    for (why, &k) in why.into_iter().zip(after) {
        let slot = if k == 0 { &mut person } else { &mut of_block[k - 1] };
        if slot.replace(why).is_some() {
            return Err(Refusal::new("why_twice", "two `--why` for one wait: a block takes the one after it"));
        }
    }
    if person.is_some() && !waiting_for_human {
        return Err(Refusal::new("why_unbound", "a `--why` before any `--blocked-by` needs `--waiting-for-human`"));
    }
    Ok((blocked_by.into_iter().zip(of_block).map(|(by, why)| Wait { by, why }).collect(), person))
}

/// The command `matches` holds, each `--why` placed among the
/// `--blocked-by` before it (`after`), which derive cannot see.
pub fn parsed(matches: &clap::ArgMatches) -> Result<Cli, clap::Error> {
    use clap::FromArgMatches;
    let mut cli = Cli::from_arg_matches(matches)?;
    let placed = |m: &clap::ArgMatches| {
        let blocks: Vec<usize> = m.indices_of("blocked_by").map(Iterator::collect).unwrap_or_default();
        let whys = m.indices_of("why").into_iter().flatten();
        whys.map(|w| blocks.iter().filter(|&&b| b < w).count()).collect::<Vec<_>>()
    };
    let sub = |m: &clap::ArgMatches, a: &str, b: &str| {
        m.subcommand_matches(a).and_then(|m| m.subcommand_matches(b)).map(placed).unwrap_or_default()
    };
    match &mut cli.command {
        Top::Issue(IssueCmd::Add { after, .. }) => *after = sub(matches, "issue", "add"),
        Top::Worker(WorkerCmd::File { after, .. }) => *after = sub(matches, "worker", "file"),
        _ => {}
    }
    Ok(cli)
}

/// The body given by `--body`, or read as UTF-8 text from `--body-file`
/// (`-` is stdin), as is.
fn body_text(body: Option<String>, file: Option<PathBuf>) -> Result<Option<String>, Refusal> {
    let Some(file) = file else { return Ok(body) };
    let bytes = if file.as_os_str() == "-" {
        let mut b = Vec::new();
        std::io::stdin().read_to_end(&mut b).map(|_| b)
    } else {
        std::fs::read(&file)
    };
    let bytes = bytes.map_err(|e| Refusal::new("io", format!("{}: {e}", file.display())))?;
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| Refusal::new("not_utf8", format!("{} is not UTF-8 text", file.display())))
}

/// What the file `path` holds, or stdin for `-`, as UTF-8 text.
fn given(path: PathBuf) -> Result<String, Refusal> {
    Ok(body_text(None, Some(path))?.unwrap_or_default())
}

/// The directory this process runs in: where a heavy command run by hand runs.
fn here() -> Result<PathBuf, Refusal> {
    std::env::current_dir().map_err(|e| Refusal::new("io", e.to_string()))
}

/// The line a heavy command run by hand runs: its words as typed.
fn line(command: &[String]) -> String {
    command.iter().map(|w| shell_word(w)).collect::<Vec<_>>().join(" ")
}

/// `s` as one word of the line `worker exclusive` runs: bare where a shell
/// reads it as it is, so the queue shows the command as it was typed.
fn shell_word(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "/._-=:,@+".contains(c)) {
        s.into()
    } else {
        factorium_harness::quoted(s)
    }
}

/// Prints `change` as a stream's event, one line `{"event": …}`, at once;
/// false once stdout takes no more, its reader gone.
fn emitted(change: &serde_json::Value) -> bool {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    writeln!(out, "{}", serde_json::json!({ "event": change })).and_then(|()| out.flush()).is_ok()
}
