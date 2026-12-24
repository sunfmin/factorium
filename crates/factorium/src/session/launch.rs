//! A session for a role: who runs a command, what each may run, and how a
//! session of a role is opened. A worker's session starts in its worktree
//! with its brief; the watch's in its home, its rules for its brief. Both
//! get the engine, model and account stablehand picks, started by the command stablehand keeps for that engine,
//! the account's login (`stablehand credential`: a token by a file, or its login files linked), this factorium on PATH and its database,
//! the guard, and their rules; a worker whose role changes under it is
//! told once. The environment names that tell a session's
//! commands who runs them live here and nowhere else.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use factorium_domain::declared::FITS;
use factorium_domain::issue::{Author, Conversation, On};
use factorium_domain::kit::{Ask, Choice, Kit, Kits, Picked, kit_id};
use factorium_domain::outbox::Sender;
use factorium_domain::tracker::WorkerRow;
use factorium_domain::worker::{NoteRoleTold, RoleRead, Route, TellRole, Workers};
use factorium_harness::{Call, Harness, Kept, RULES, Start};
use factorium_host::TMPDIR;
use factum::{Uuid, Value};
use serde_json::json;

use crate::accounts::{Credential, engine_commands};

use crate::kept::WorkerBranch;
use crate::{Answer, App, Refusal, Want, fail};

/// The database a command opens, when `--db` does not say.
pub const DB_ENV: &str = "FACTORIUM_DB";
/// A worker's session: the worker's id.
const WORKER_ENV: &str = "FACTORIUM_WORKER";
/// The watch's session.
const WATCH_ENV: &str = "FACTORIUM_WATCH";
/// The title of the watch's terminal; a worker's is `<checkout>#<n>`.
pub(crate) const WATCH_TITLE: &str = "factorium watch";
/// The rules every worker is given, beside the repo's own, but for the
/// steps it runs before it hands in ([`worker_rules`]).
const WORKER_RULES: &str = include_str!("worker_rules.md");
/// The rules the watch is given; its brief too.
const WATCH_RULES: &str = include_str!("watch_rules.md");

/// The subcommands a worker runs too, each `(command, subcommand)`: they
/// change nothing. The tracker's, as a repo's gate reads it; the list of
/// checkouts, as a tool run in a worker reads where each checkout proves
/// (docs/adr/0026).
const LIST_READS: [(&str, &str); 3] = [("issue", "show"), ("issue", "list"), ("checkout", "list")];

/// The top-level commands a worker runs too, whatever their arguments: they
/// read the host and change nothing, as an issue that files a measurement
/// asks its worker to read them (docs/adr/0026).
const HOST_READS: [&str; 4] = ["spent", "doctor", "workers", "changes"];

/// Who runs a command, by the environment its session was started with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Caller {
    Owner,
    /// A worker's session; its id, if the environment holds a good one.
    Worker(Option<Uuid>),
    Watch,
}

/// The agent conversation this process was started in, by its environment.
pub fn conversation() -> Option<Conversation> {
    let (harness, id) = Harness::conversation(|name| std::env::var(name).ok())?;
    Some(Conversation { engine: harness.key().into(), id })
}

impl Caller {
    /// The caller of this process.
    pub fn here() -> Caller {
        if let Some(id) = std::env::var_os(WORKER_ENV) {
            Caller::Worker(id.to_str().and_then(|w| w.parse().ok()))
        } else if std::env::var_os(WATCH_ENV).is_some() {
            Caller::Watch
        } else {
            Caller::Owner
        }
    }

    /// Its name, as the events record who ran a command.
    pub fn by(&self) -> &'static str {
        match self {
            Caller::Owner => "owner",
            Caller::Worker(_) => "worker",
            Caller::Watch => factorium_domain::issue::WATCH,
        }
    }

    /// Who a comment it writes is by.
    pub fn author(&self) -> Author {
        match self {
            Caller::Watch => Author::Watch,
            Caller::Worker(Some(id)) => Author::Worker(*id),
            Caller::Owner | Caller::Worker(None) => Author::Owner,
        }
    }

    /// The worker it is.
    pub fn worker(&self) -> Answer<Uuid> {
        match self {
            Caller::Worker(Some(id)) => Ok(*id),
            _ => {
                Err(Refusal::new("not_a_worker", format!("only a worker's session runs this: {WORKER_ENV} is not set")))
            }
        }
    }

    /// Refuses the top command `command` (`worker`, `issue`, …), its
    /// subcommand `sub` (`show`, or "" for none), if it may not run it: a
    /// worker runs only `worker`, the tracker's and the checkouts' reads
    /// ([`LIST_READS`]), the host's ([`HOST_READS`]) and `settings` that sets
    /// nothing, and only the watch `watch`. `sets`: `settings` is given more
    /// than a setting's name; of any other command it says nothing.
    pub fn may_run(&self, command: &str, sub: &str, sets: bool) -> Answer<()> {
        match (command, self) {
            ("worker" | "guard", _) => Ok(()),
            // A gate run under a worker carries its environment: a read of the
            // tracker answers it as it answers the landing's gate, which carries none.
            (top, Caller::Worker(_)) if LIST_READS.contains(&(top, sub)) => Ok(()),
            (read, Caller::Worker(_)) if HOST_READS.contains(&read) => Ok(()),
            // A tool run in a worker reads a setting (docs/adr/0026).
            ("settings", Caller::Worker(_)) if !sets => Ok(()),
            // The watch lives under the daemon: stopping it ends the watch too.
            ("stop", Caller::Worker(_) | Caller::Watch) => Err(Refusal::new(
                "guarded",
                "the daemon is not stopped from a session: it swaps to a newly installed binary on its own, \
                 between ticks, after any cut (`factorium cut` included)",
            )),
            (_, Caller::Worker(_)) => Err(Refusal::new(
                "guarded",
                format!(
                    "a worker runs only `factorium worker …`, the reads of the tracker and the checkouts ({}), the host's ({}), \
                     the settings (`settings`, `settings <name>`, with no value and no flag) \
                     and any command's help (`factorium help <command>`, `factorium <command> --help`); \
                     a worker writes only its own issue, through `factorium worker …`",
                    LIST_READS.map(|(c, s)| format!("`{c} {s}`")).join(", "),
                    HOST_READS.map(|s| format!("`{s}`")).join(", "),
                ),
            )),
            ("moontractor", Caller::Watch) => Err(Refusal::new("guarded", "only the owner runs moontractor")),
            ("watch", Caller::Owner) => Err(Refusal::new("guarded", "only the watch runs `factorium watch …`")),
            _ => Ok(()),
        }
    }

    /// The guard hook's answer to the tool call `payload` harness `harness`
    /// is about to make: nothing when it may run, else why not and the exit
    /// code that harness refuses with. A call it cannot read is refused, and
    /// so is any call of a harness it does not know, with 2, the code every
    /// harness refuses with.
    pub fn guard(&self, harness: &str, payload: &str) -> Result<(), (u8, String)> {
        let Some(h) = Harness::read(harness) else {
            return Err((2, format!("the guard knows no harness `{harness}`")));
        };
        let why = match h.shell_call(payload) {
            Call::NotShell => return Ok(()),
            Call::Unreadable(why) => format!("the guard cannot read this tool call ({why})"),
            Call::Shell(line) => match self.may_run_line(&line) {
                Ok(()) => return Ok(()),
                Err(refusal) => refusal.message,
            },
        };
        Err((h.refused(), why))
    }

    /// Refuses the shell `line` its session would run, as the guard hook:
    /// each factorium command in it as [`Caller::may_run`] says, but any
    /// command's help to every caller ([`asks_help`]), a worker
    /// never pushes, a worker's `brew install|upgrade|reinstall` runs
    /// only under `factorium worker exclusive`, neither a worker nor the
    /// watch ends processes by pattern ([`by_pattern`]), and neither starts a
    /// CPU hog on purpose ([`super::hog`]).
    pub fn may_run_line(&self, line: &str) -> Answer<()> {
        // Each command the line runs (quoted text and heredoc bodies are data),
        // past variable assignments and the words that run the next one (`env`, `then`, …).
        // `found`: the command before is a `pgrep` by pattern, whose pids a `kill` that names none takes.
        let mut found = false;
        for command in shell_commands(line) {
            let fed = std::mem::take(&mut found);
            let runs = shell_run(&command);
            if !matches!(self, Caller::Owner) && hog_starts(runs) {
                return Err(Refusal::new("guarded", HOG_WHY));
            }
            let mut words = runs.iter().map(String::as_str);
            let Some(command) = words.next() else { continue };
            match command.rsplit('/').next() {
                Some("factorium") => {
                    let args: Vec<&str> = words.collect();
                    if !asks_help(&args) {
                        let (top, rest) = args.split_first().map_or(("", &[][..]), |(top, rest)| (*top, rest));
                        let given: Vec<&str> = past_redirections(rest.iter().copied()).collect();
                        let sets = given.len() > 1 || given.iter().any(|w| w.starts_with('-'));
                        self.may_run(top, rest.first().copied().unwrap_or(""), sets)?;
                    }
                }
                Some("git") if matches!(self, Caller::Worker(_)) => {
                    // The subcommand: past git's own options, `-C dir` and `-c x=y` taking a word.
                    while let Some(w) = words.next() {
                        if w == "-C" || w == "-c" {
                            words.next();
                        } else if !w.starts_with('-') {
                            if w == "push" {
                                let why = "a worker does not push: `factorium worker done` lands your branch";
                                return Err(Refusal::new("guarded", why));
                            }
                            break;
                        }
                    }
                }
                // A worker's brew runs under `worker exclusive`, which is a factorium
                // line, so this sees only a brew the heavy queue would not: one that
                // installs may build a toolchain from source.
                Some("brew") if matches!(self, Caller::Worker(_)) => {
                    let sub = words.find(|w| !w.starts_with('-')).unwrap_or("");
                    if ["install", "upgrade", "reinstall"].contains(&sub) {
                        let why = format!(
                            "a worker's `brew {sub}` can build a toolchain from source and load the whole host, \
                             so it runs in the heavy queue: `factorium worker exclusive -- brew {sub} …`; \
                             for a toolchain, prefer a prebuilt, pinned install in the home, such as \
                             `mise install <tool>@<version>`"
                        );
                        return Err(Refusal::new("guarded", why));
                    }
                }
                Some("pgrep") => found = by_pattern(words),
                Some(end @ ("pkill" | "killall" | "kill")) if !matches!(self, Caller::Owner) => {
                    let matches = match end {
                        "pkill" => by_pattern(words),
                        "kill" => fed && !words.any(|w| w.starts_with(['$', '%']) || w.parse::<u32>().is_ok()),
                        _ => true,
                    };
                    if matches {
                        let why = "a session ends only processes it started, by number: every session runs as one \
                                   user, so a match by name or command line ends other workers, the watch and the \
                                   owner's programs. Keep the pid when you start it (`cmd & echo $! > pidfile`) and \
                                   `kill` that pid (its children: `pkill -P <pid>`); with the pid lost, list with \
                                   `pgrep -fl <pattern>` or `lsof -nP -iTCP:<port> -sTCP:LISTEN`, see that it is \
                                   yours, then `kill <pid>`";
                        return Err(Refusal::new("guarded", why));
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}

/// Whether factorium given `args` only prints a command's help, which changes
/// nothing, so every caller may read it: `help …`, or `-h`/`--help` before any
/// `--` (past it, a word is the run command's).
fn asks_help(args: &[&str]) -> bool {
    args.first() == Some(&"help") || args.iter().take_while(|w| **w != "--").any(|w| ["-h", "--help"].contains(w))
}

/// `args` without redirections, each one's file in its word or the next.
fn past_redirections<'a>(args: impl Iterator<Item = &'a str>) -> impl Iterator<Item = &'a str> {
    let mut file_next = false;
    args.filter(move |w| {
        let to = w.trim_start_matches(|c: char| c.is_ascii_digit()).strip_prefix(['>', '<']);
        let file = std::mem::replace(&mut file_next, to.is_some_and(|to| to.trim_start_matches('>').is_empty()));
        !file && to.is_none()
    })
}

/// Whether a `pkill` or `pgrep` given `args` picks processes by more than
/// numbers: it has a pattern, takes all but what it names (`-v`), or is not
/// bound to a parent (`-P`), a group (`-g`) or a pidfile (`-F`).
fn by_pattern<'a>(args: impl Iterator<Item = &'a str>) -> bool {
    let mut args = past_redirections(args);
    let mut bound = false;
    while let Some(w) = args.next() {
        let Some(options) = w.strip_prefix('-') else { return true };
        // A signal's name (`-TERM`, `-STOP`) holds no options.
        if options.len() > 1 && options.chars().all(|c| c.is_ascii_uppercase()) {
            continue;
        }
        if let Some(at) = options.find(['P', 'g', 'F', 'G', 'U', 'd', 't', 'u', 'v']) {
            let (option, value) = options[at..].split_at(1);
            if option == "v" {
                return true;
            }
            bound |= ["P", "g", "F"].contains(&option);
            if value.is_empty() {
                args.next();
            }
        }
    }
    !bound
}

/// The role a session is opened for, and where.
pub(crate) enum Role<'a> {
    /// A worker in its worktree, handed `brief`, which `name` names.
    /// `role`: the role directory its issue names, whose rules and skills it
    /// starts with beside the worker's rules.
    Worker {
        id: Uuid,
        checkout: &'a str,
        worktree: &'a Path,
        name: &'a str,
        title: &'a str,
        brief: &'a str,
        role: Option<&'a str>,
    },
    /// The watch, in its home.
    Watch,
}

/// What a session starts on: the kit's choice and its account.
pub(crate) struct Pick {
    pub(crate) harness: Harness,
    /// The account it starts on, if its harness takes one.
    pub(crate) account: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) command: String,
    /// The home this host keeps for sessions on the account's bound login;
    /// `None`: no account, or a portable login.
    pub(crate) home: Option<PathBuf>,
    /// The account's portable login, its variables, kept off the terminal's
    /// command line.
    pub(crate) secrets: Vec<(String, String)>,
    /// The account's bound login's files, linked into its home (`Start::logins`).
    pub(crate) logins: Vec<(String, PathBuf)>,
}

/// A session opened: its terminal, the brief it was handed, and the line to
/// type at it to hand it that brief once its harness is up, if its start
/// line does not.
pub(crate) struct Opened {
    pub(crate) terminal: String,
    pub(crate) backend: String,
    pub(crate) brief: PathBuf,
    pub(crate) typed: Option<String>,
    /// The watch's: the hash of the rules it was briefed with.
    pub(crate) rules: Option<String>,
    /// A worker's with a role: what its role gave it ([`role_dir`]).
    pub(crate) role: Option<RoleRead>,
    /// Where it keeps its files, as its start decided: its start record
    /// keeps it for every reader of them.
    pub(crate) home: String,
}

fn io(e: std::io::Error) -> Refusal {
    Refusal::new("io", e.to_string())
}

impl App {
    /// The watch's home and the brief its session is handed there.
    pub(crate) fn watch_home(&self) -> (PathBuf, PathBuf) {
        (self.data().watch(), self.data().watch_brief())
    }

    /// The rules this binary briefs the watch with, on this database.
    fn watch_rules(&self) -> String {
        WATCH_RULES.replace("{db}", &self.db.to_string_lossy())
    }

    /// The hash of the rules this binary briefs the watch with: a watch
    /// briefed with others is restarted between rounds.
    pub(crate) fn watch_rules_hash(&self) -> String {
        rules_hash_of(&self.watch_rules())
    }

    /// What a session for `checkout` (the watch: `""`) starts on now, as
    /// `on` names (its issue's account and model, if any), with its
    /// account's environment; refused `no_harness` when it cannot.
    pub(crate) async fn pick(&self, checkout: &str, on: &On) -> Answer<Pick> {
        let choice = self.choice(checkout, on).await?;
        self.pick_of(choice)
    }

    /// What [`App::pick`] would start a session for `checkout` on now, its
    /// account's environment not read: whether one can start. One
    /// `stablehand pick`, narrowed by the checkout's pin and the issue's
    /// model; an issue naming an account narrows it to that account's
    /// engine.
    pub(crate) async fn choice(&self, checkout: &str, on: &On) -> Answer<Choice> {
        let model = on.model.as_deref();
        let Some(account) = on.account.as_deref() else {
            return self
                .choose_by(|kit, commands, now, pick| {
                    kit.choose(checkout, model, now, commands, pick(&kit.ask(checkout, model)))
                })
                .await;
        };
        let kept = self.kept_account(account).map_err(|r| Refusal::new("no_harness", r.message))?;
        if let Some(why) = kept.unusable {
            return Err(Refusal::new("no_harness", format!("account {account} cannot be used here: {why}")));
        }
        let engine = kept.engine;
        self.choose_by(|kit, commands, _, pick| {
            let ask = Ask { engines: vec![engine.clone()], model: model.map(Into::into) };
            kit.choose_on(checkout, account, &engine, model, commands, &pick(&ask)?)
        })
        .await
    }

    /// What a session starts on now, as `choose` chooses from the kit, the
    /// time and stablehand's pick, with its account's environment; refused
    /// `no_harness` when it cannot.
    pub(crate) async fn pick_by(
        &self,
        choose: impl FnOnce(
            &Kit,
            &BTreeMap<String, String>,
            i64,
            &mut dyn FnMut(&Ask) -> Result<Picked, String>,
        ) -> Result<Choice, String>,
    ) -> Answer<Pick> {
        let choice = self.choose_by(choose).await?;
        self.pick_of(choice)
    }

    /// What `choose` chooses from the kit, each engine's command (the one
    /// stablehand keeps, `stablehand command show`, else its bare program),
    /// the time and stablehand's pick (`stablehand pick`), told the
    /// sessions factorium runs on each account; refused `no_harness` when
    /// it cannot. While stablehand's commands cannot be read, every pick
    /// fails as that read did.
    async fn choose_by(
        &self,
        choose: impl FnOnce(
            &Kit,
            &BTreeMap<String, String>,
            i64,
            &mut dyn FnMut(&Ask) -> Result<Picked, String>,
        ) -> Result<Choice, String>,
    ) -> Answer<Choice> {
        let kit = self.state::<Kits>(kit_id()).await?;
        let running = self.running().await?;
        let kept = self.kept_commands().map_err(|r| r.message);
        let commands = engine_commands(kept.as_ref().unwrap_or(&BTreeMap::new()));
        let mut pick = |ask: &Ask| match &kept {
            Ok(_) => self.picked(ask, &running),
            Err(why) => Err(why.clone()),
        };
        choose(&kit, &commands, self.now(), &mut pick).map_err(fail("no_harness"))
    }

    /// A session on `choice`, handed its account's login as stablehand
    /// gives it (`stablehand credential`).
    fn pick_of(&self, choice: Choice) -> Answer<Pick> {
        let harness =
            Harness::read(&choice.harness).ok_or_else(|| Refusal::new("no_harness", choice.harness.clone()))?;
        let (home, credential) = match &choice.account {
            Some(a) => {
                let credential = self.credential(a).map_err(|r| Refusal::new("no_harness", r.message))?;
                let home = (!credential.files.is_empty()).then(|| self.data().kept_on(harness.key(), a));
                (home, credential)
            }
            None => (None, Credential { env: Vec::new(), files: Vec::new() }),
        };
        let (model, command) = (choice.model, choice.command);
        let (secrets, logins) = (credential.env, credential.files);
        Ok(Pick { harness, account: choice.account, home, model, command, secrets, logins })
    }

    /// Opens a terminal running a session of `role` on `pick`, its brief
    /// written for it.
    pub(crate) fn open_session(&self, role: Role, pick: &Pick, backend: &str) -> Answer<Opened> {
        let (mut rules_hash, mut role_read) = (None, None);
        let (dir, worktree, brief, title, group, mut env) = match role {
            Role::Worker { id, checkout, worktree, name, title, brief, role } => {
                let path = self.data().brief(name);
                std::fs::create_dir_all(path.parent().expect("a parent")).map_err(io)?;
                std::fs::write(&path, brief).map_err(io)?;
                let dir = match role {
                    None => self.data().worker_role(),
                    Some(_) => self.data().issue_role(name),
                };
                role_read = role_dir(&dir, role.map(Path::new)).map_err(io)?;
                let tmp = self.data().worker_tmp(name);
                std::fs::create_dir_all(&tmp).map_err(io)?;
                (
                    dir,
                    worktree.to_path_buf(),
                    path,
                    title.to_string(),
                    format!("factorium:{checkout}"),
                    vec![(WORKER_ENV, id.to_string()), (TMPDIR, tmp.to_string_lossy().into_owned())],
                )
            }
            Role::Watch => {
                let (home, brief) = self.watch_home();
                self.host.git(&home).init("The watch's home").map_err(fail("git"))?;
                let rules = self.watch_rules();
                std::fs::write(home.join(RULES), &rules).map_err(io)?;
                std::fs::write(&brief, &rules).map_err(io)?;
                rules_hash = Some(rules_hash_of(&rules));
                (
                    home.clone(),
                    home,
                    brief,
                    WATCH_TITLE.to_string(),
                    "factorium".to_string(),
                    vec![(WATCH_ENV, "1".to_string())],
                )
            }
        };
        // The session runs factorium by name: this one, on this database.
        env.push((DB_ENV, self.db.to_string_lossy().into_owned()));
        let session = SessionEnv::new(self, pick)?;
        env.push(("PATH", session.path().to_string()));
        let (dir_text, worktree_text, brief_text) =
            (dir.to_string_lossy(), worktree.to_string_lossy(), brief.to_string_lossy());
        let (home, user_home) = (self.home_at(pick.harness, pick.home.as_deref()), self.host.home());
        let start = Start {
            command: &pick.command,
            dir: &dir_text,
            worktree: &worktree_text,
            model: pick.model.as_deref(),
            guard: &session.exe,
            home: &home,
            user_home: &user_home,
            logins: &pick.logins,
            env,
            brief: &brief_text,
            secrets: session.secrets_file(),
        };
        let (terminal, typed) = self.open_terminal(pick, &start, &worktree, &title, backend, Some(&group))?;
        session.hand_over();
        let home = home.path().to_string_lossy().into_owned();
        Ok(Opened { terminal, backend: backend.into(), brief, typed, rules: rules_hash, role: role_read, home })
    }

    /// A role changed under a live worker (factorium#273): its session read
    /// its role once, at its start, and a role directory is linked live.
    /// Tells each live worker whose role changed since it last knew of it,
    /// once, through its outbox as a comment is; its session's rules are
    /// written again with the role's new ones, and what it was told is
    /// recorded. One waiting for the watch, unless parked on its engine's
    /// limit, is told once it works again. What each is owed is recorded
    /// in its outbox, then all of them are typed at at once (factorium#279),
    /// beside the ticks: no tick waits on the backend's delivery (factorium#311).
    /// Answers each one told, its delivery as it stands now: `queued` while
    /// it is typed.
    pub(crate) async fn tell_role_changes(&self, live: &[WorkerRow]) -> Answer<Vec<Value>> {
        self.typed_beside().await?;
        let mut owed = Vec::new();
        for row in live {
            let wk = self.state::<Workers>(row.worker).await?;
            let Some(known) = wk.role_known() else { continue };
            let st = wk.started.as_ref().expect("a worker with a role started");
            let dir = &st.role.as_ref().expect("it has a role").dir;
            let now = read_role(Path::new(dir)).map_err(|e| Refusal::new("io", format!("its role {dir}: {e}")))?;
            if now.hash == known.hash {
                continue;
            }
            let Some(live) = self.live_or_none(row.worker, Want::Any).await? else { continue };
            if live.wait.route(Sender::Role) == Route::Watch {
                continue;
            }
            let changed = now.changed_from(&known.files);
            let name = WorkerBranch { checkout: st.checkout.clone(), number: st.number, attempt: st.attempt }.worker();
            let session_dir = self.data().issue_role(&name);
            let mut also = String::new();
            if changed.iter().any(|f| f == RULES) {
                write_role_rules(&session_dir, Path::new(dir)).map_err(|e| Refusal::new("io", e.to_string()))?;
                also = format!(
                    ", and your own rules, written again with its new ones: `{}`",
                    session_dir.join(RULES).display()
                );
            }
            let text = format!(
                "your role `{dir}` changed since you last read it: {}. Before your next step, re-read its core skill and each changed file{also}.",
                changed.iter().map(|f| format!("`{f}`")).collect::<Vec<_>>().join(", ")
            );
            let n = self.give(&live.session, Sender::Role, &text).await?;
            self.submit::<NoteRoleTold>(TellRole { worker: row.worker, read: now }).await?;
            owed.push((row.worker, changed, live.session, n));
        }
        self.flush_beside(owed.iter().map(|(_, _, s, _)| s))?;
        let mut told = Vec::new();
        for (worker, changed, s, n) in owed {
            let given = self.outbox(&s).await?.messages.into_iter().find(|m| m.n == n);
            let delivery = given.and_then(|m| m.outcome).map_or("queued", |o| o.word());
            told.push(json!({ "worker": worker, "changed": changed, "delivery": delivery }));
        }
        Ok(told)
    }

    /// Opens the terminal of the session `start` says: its terminal, and
    /// the line to type at it once its harness is up.
    fn open_terminal(
        &self,
        pick: &Pick,
        start: &Start,
        at: &Path,
        title: &str,
        backend: &str,
        group: Option<&str>,
    ) -> Answer<(String, Option<String>)> {
        let launched = pick.harness.launch(start).map_err(|e| Refusal::new("harness", e))?;
        for kept in &launched.kept {
            keep(kept).map_err(io)?;
        }
        #[cfg(target_os = "macos")]
        pick.harness.prepare_keychain(start.user_home, start.home.path()).map_err(io)?;
        let terminal = self.host.backend(backend).open(at, title, &launched.line, group).map_err(fail("backend"))?;
        Ok((terminal, launched.typed))
    }
}

/// The environment a session on a pick runs in, a terminal's or a headless
/// ask's: its PATH, and its account's secrets in a file only this user may
/// read, which its line reads first and removes. Dropped before a shell took
/// the file over ([`SessionEnv::hand_over`]), it removes the file itself.
pub(crate) struct SessionEnv {
    /// This factorium's executable.
    pub(crate) exe: String,
    path: String,
    secrets: Option<String>,
}

impl SessionEnv {
    pub(crate) fn new(app: &App, pick: &Pick) -> Answer<SessionEnv> {
        let exe = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or("factorium".into());
        // This factorium, then the kit program's directory: what it runs by name is beside it.
        let mut path: Vec<String> = Path::new(&exe).parent().map(|bin| bin.display().to_string()).into_iter().collect();
        path.extend(program_dir(&pick.command, &app.host.home()));
        path.push(std::env::var("PATH").unwrap_or_default());
        let secrets = (!pick.secrets.is_empty()).then(|| write_secrets(app, &pick.secrets)).transpose()?;
        Ok(SessionEnv { exe, path: path.join(":"), secrets })
    }

    pub(crate) fn path(&self) -> &str {
        &self.path
    }

    pub(crate) fn secrets_file(&self) -> Option<&str> {
        self.secrets.as_deref()
    }

    /// Hands the secrets file to the shell that started: its line removes it.
    pub(crate) fn hand_over(mut self) {
        self.secrets = None;
    }
}

impl Drop for SessionEnv {
    fn drop(&mut self) {
        let _ = self.secrets.take().map(std::fs::remove_file);
    }
}

/// Writes `secrets` to a new file only this user may read: its path.
fn write_secrets(app: &App, secrets: &[(String, String)]) -> Answer<String> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let dir = app.data().secrets();
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir).map_err(io)?;
    let file = dir.join(format!("{}.sh", uuid::Uuid::now_v7()));
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&file).map_err(io)?;
    std::io::Write::write_all(&mut f, factorium_harness::secrets_file(secrets).as_bytes()).map_err(io)?;
    Ok(file.to_string_lossy().into_owned())
}

/// Makes `dir` the directory a worker's session starts in: its rules
/// ([`RULES`]) the worker's, then, where its issue names a role, that role's
/// own rules; its skills ([`factorium_harness::SKILLS`]) the role's, by a
/// link, else none. The role's directory is read, never written. Answers,
/// where there is a role, what it gave: its rules and every file under its
/// skills, read now ([`read_role`]).
fn role_dir(dir: &Path, role: Option<&Path>) -> std::io::Result<Option<RoleRead>> {
    let skills = dir.join(factorium_harness::SKILLS);
    let Some(role) = role else {
        std::fs::create_dir_all(&skills)?;
        return std::fs::write(dir.join(RULES), worker_rules()).map(|()| None);
    };
    std::fs::create_dir_all(skills.parent().expect("a parent"))?;
    let _ = std::fs::remove_file(&skills).or_else(|_| std::fs::remove_dir_all(&skills));
    match role.join(factorium_harness::SKILLS) {
        theirs if theirs.is_dir() => std::os::unix::fs::symlink(theirs, &skills)?,
        _ => std::fs::create_dir_all(&skills)?,
    }
    write_role_rules(dir, role)?;
    read_role(role).map(Some)
}

/// The example, in a worker's rules and its brief, of a gate's cheap steps
/// to run before it hands in: factorium's own, the fits' by their calls.
pub(crate) fn cheap_steps() -> String {
    let fits = FITS.iter().filter(|f| f.before_done).map(|f| format!(", `{}`", f.call));
    format!("for factorium `./lines.sh`, fmt, clippy{}", fits.collect::<String>())
}

fn worker_rules() -> String {
    WORKER_RULES.replace("{cheap_steps}", &cheap_steps())
}

/// Writes the rules of a worker's session in `dir`: the worker's, then
/// `role`'s own, as they are now.
fn write_role_rules(dir: &Path, role: &Path) -> std::io::Result<()> {
    let own = std::fs::read_to_string(role.join(RULES)).unwrap_or_default();
    std::fs::write(dir.join(RULES), format!("{}\n# Your role ({})\n\n{own}", worker_rules(), role.display()))
}

/// What role directory `role` holds now: a hash of its rules and of every
/// file under its skills, followed through links, each file's path under
/// the skills and its bytes, in path order, each part led by its length so
/// no two contents read alike; and each of those files by its path under
/// `role`, with a hash of its bytes.
fn read_role(role: &Path) -> std::io::Result<RoleRead> {
    let rules = std::fs::read(role.join(RULES)).unwrap_or_default();
    let skills = role.join(factorium_harness::SKILLS);
    let mut found = Vec::new();
    if skills.is_dir() {
        files_under(&skills, Path::new(""), &mut found)?;
    }
    found.sort();
    let mut all = Vec::new();
    let mut part = |bytes: &[u8]| {
        all.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        all.extend_from_slice(bytes);
    };
    part(&rules);
    let mut files = BTreeMap::from([(RULES.to_string(), hash_of(&rules))]);
    for rel in found {
        let bytes = std::fs::read(skills.join(&rel))?;
        part(rel.to_string_lossy().as_bytes());
        part(&bytes);
        files.insert(Path::new(factorium_harness::SKILLS).join(&rel).to_string_lossy().into_owned(), hash_of(&bytes));
    }
    Ok(RoleRead { hash: hash_of(&all), files })
}

/// Each file under `dir/rel`, by its path under `dir`, links followed.
fn files_under(dir: &Path, rel: &Path, files: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir.join(rel))? {
        let rel = rel.join(entry?.file_name());
        if std::fs::metadata(dir.join(&rel))?.is_dir() {
            files_under(dir, &rel, files)?;
        } else {
            files.push(rel);
        }
    }
    Ok(())
}

/// A hash of `rules` that is the same from one build to the next.
fn rules_hash_of(rules: &str) -> String {
    hash_of(rules.as_bytes())
}

/// A hash of `bytes` that is the same from one build to the next (64-bit
/// FNV-1a), as hex.
fn hash_of(bytes: &[u8]) -> String {
    let h = bytes.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3));
    format!("{h:016x}")
}

/// Puts one thing a session's home holds in place. A file is written whole
/// and then moved in, for its user alone: a session starting beside it reads
/// the last one written, never half of one.
fn keep(kept: &Kept) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let (Kept::Dir { path } | Kept::File { path, .. } | Kept::Link { path, .. }) = kept;
    std::fs::create_dir_all(path.parent().unwrap_or(Path::new("/")))?;
    match kept {
        Kept::Dir { path } => std::fs::create_dir_all(path)?,
        Kept::Link { path, to } => {
            if path.symlink_metadata().is_err() {
                std::os::unix::fs::symlink(to, path)?;
            }
        }
        Kept::File { path, text } => {
            let fresh = path.with_extension(format!("{}.new", uuid::Uuid::now_v7()));
            let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&fresh)?;
            std::io::Write::write_all(&mut f, text.as_bytes())?;
            std::fs::rename(&fresh, path)?;
        }
    }
    Ok(())
}

/// The directory of the program a session's `command` names by path, as its
/// first word: absolute, or under the host user's `home` as `~/`. A program
/// named by name is found on the PATH already.
fn program_dir(command: &str, home: &Path) -> Option<String> {
    let program = command.split_whitespace().next()?;
    let path = match program.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None if program.starts_with('/') => PathBuf::from(program),
        None => return None,
    };
    Some(path.parent()?.display().to_string())
}

/// A stretch of shell code being read by [`shell_commands`]: closing char (`)` or `` ` ``),
/// whether a double quote is open, completed words, and the current word.
#[derive(Default)]
struct Frame {
    close: Option<char>,
    double: bool,
    words: Vec<String>,
    word: Option<String>,
}

impl Frame {
    fn word(&mut self) -> &mut String {
        self.word.get_or_insert_default()
    }

    fn word_end(&mut self) {
        self.words.extend(self.word.take());
    }

    fn end(&mut self, done: &mut Vec<Vec<String>>) {
        self.word_end();
        if !self.words.is_empty() {
            done.push(std::mem::take(&mut self.words));
        }
    }
}

/// Each command the shell `line` runs, as its words: split at shell operators and substitutions
/// outside quotes (and substitutions inside double quotes), dropping `#` comments and heredoc bodies.
fn shell_commands(line: &str) -> Vec<Vec<String>> {
    let chars: Vec<char> = line.chars().collect();
    let (mut done, mut frames, mut heredocs, mut i) = (Vec::new(), vec![Frame::default()], Vec::new(), 0);
    let open = |close| Frame { close: Some(close), ..Frame::default() };
    while let Some(f) = frames.last_mut().filter(|_| i < chars.len()) {
        let (c, next) = (chars[i], chars.get(i + 1).copied());
        match (f.double, c) {
            (_, '\\') => {
                if let Some(n) = next.filter(|n| *n != '\n') {
                    f.word().push(n);
                }
                i += 1;
            }
            (true, '"') => f.double = false,
            (_, '$') if next == Some('(') => {
                f.word();
                frames.push(open(')'));
                i += 1;
            }
            (false, c) if f.close == Some(c) => {
                f.end(&mut done);
                frames.pop();
            }
            (_, '`') => {
                f.word();
                frames.push(open('`'));
            }
            (true, _) => f.word().push(c),
            (false, '"') => {
                f.word();
                f.double = true;
            }
            (false, '\'') => {
                let end = chars[i + 1..].iter().position(|&q| q == '\'').map_or(chars.len(), |p| i + 1 + p);
                f.word().extend(&chars[i + 1..end]);
                i = end;
            }
            (false, '#') if f.word.is_none() => {
                i = chars[i..].iter().position(|&n| n == '\n').map_or(chars.len(), |p| i + p) - 1;
            }
            (false, '<') if next == Some('<') && chars.get(i + 2) != Some(&'<') => {
                i = heredoc(&chars, i + 2, &mut heredocs) - 1;
            }
            (false, '(') => frames.push(open(')')),
            (false, '\n') => {
                f.end(&mut done);
                for (delimiter, tabs) in heredocs.drain(..) {
                    while i < chars.len() {
                        let start = i + 1;
                        i = chars[start..].iter().position(|&n| n == '\n').map_or(chars.len(), |p| start + p);
                        let body: String = chars[start.min(i)..i].iter().collect();
                        if (if tabs { body.trim_start_matches('\t') } else { &body }) == delimiter {
                            break;
                        }
                    }
                }
            }
            (false, ';' | '&' | '|' | ')') => f.end(&mut done),
            (false, ' ' | '\t') => f.word_end(),
            (false, _) => f.word().push(c),
        }
        i += 1;
    }
    while let Some(mut f) = frames.pop() {
        f.end(&mut done);
    }
    done
}

fn heredoc(chars: &[char], mut i: usize, heredocs: &mut Vec<(String, bool)>) -> usize {
    let tabs = chars.get(i) == Some(&'-');
    i += usize::from(tabs);
    while chars.get(i).is_some_and(|c| *c == ' ' || *c == '\t') {
        i += 1;
    }
    let mut delimiter = String::new();
    while let Some(&c) = chars.get(i) {
        match c {
            '\'' | '"' | '\\' => {}
            c if c.is_whitespace() || ";&|()<>".contains(c) => break,
            c => delimiter.push(c),
        }
        i += 1;
    }
    heredocs.push((delimiter, tabs));
    i
}

/// The words of `command` past variable assignments, wrappers (`env`, `then`, `do`, …),
/// empty substitutions, and options of `env`/`xargs`.
fn shell_run(command: &[String]) -> &[String] {
    let takes_options = command.first().is_some_and(|w| w == "env" || w == "xargs");
    let skipped = command
        .iter()
        .take_while(|w| {
            let assigns = w.split_once('=').is_some_and(|(n, _)| !n.is_empty() && !n.starts_with('-'));
            let runs_next = ["env", "exec", "command", "nohup", "time", "nice", "xargs"].contains(&w.as_str())
                || ["if", "then", "elif", "else", "while", "until", "do", "!", "{"].contains(&w.as_str());
            assigns || runs_next || w.is_empty() || (w.starts_with('-') && takes_options)
        })
        .count();
    &command[skipped..]
}

const HOG_WHY: &str = "a session does not load the shared host on purpose (`yes > /dev/null`, \
     `stress`/`stress-ng`, or a script that starts them): every gate and the heavy queue share its cores, \
     and a hog that never finds room stalls the queue for everyone. To reproduce a flake, run the test N \
     times on the host as it is, through `factorium worker exclusive -- <command>`, and make the test \
     judge a settled state rather than a deadline";

fn hog_starts(words: &[String]) -> bool {
    hog(words, 3)
}

fn hog(words: &[String], depth: u8) -> bool {
    let Some((first, args)) = words.split_first() else { return false };
    let depth = depth.saturating_sub(1);
    match first.rsplit('/').next().unwrap_or(first) {
        "yes" => args
            .join(" ")
            .replace("> ", ">")
            .split(' ')
            .any(|w| w.trim_start_matches('1').starts_with('>') && w.trim_start_matches(['1', '>']) == "/dev/null"),
        "stress" | "stress-ng" => true,
        "sh" | "bash" | "zsh" | "dash" | "ksh" => match args.iter().position(|w| !w.starts_with(['-', '+'])) {
            Some(at) if args[..at].iter().any(|o| !o.starts_with("--") && o.starts_with('-') && o.contains('c')) => {
                shell_commands(&args[at]).iter().any(|c| depth > 0 && hog(shell_run(c), depth))
            }
            Some(at) => depth > 0 && hog_script(&args[at], depth),
            None => false,
        },
        _ => first.contains('/') && depth > 0 && hog_script(first, depth),
    }
}

fn hog_script(path: &str, depth: u8) -> bool {
    let short = std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= 256 * 1024);
    short
        && std::fs::read_to_string(path)
            .is_ok_and(|text| shell_commands(&text).iter().any(|c| hog(shell_run(c), depth)))
}
