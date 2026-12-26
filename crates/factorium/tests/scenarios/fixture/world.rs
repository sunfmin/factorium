//! A world: a scenario's own directory, database, machine and clock, and the
//! `App` it drives as the CLI does. What it starts never outlives it.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use factorium::host::{Clock, ManualClock, Reading};
use factorium::{Answer, App, Data, Tick};
use factum::Uuid;
use serde_json::Value;

use super::fakes::{FakeHost, git_of, make_home};
use super::{BackendCall, LOOK, Terminal, bounded, installing, link_bin, unlinked, worker};

pub const GIB: u64 = 1 << 30;

/// A kit entry for Claude Code.
pub const CLAUDE: &str = "claude-code=claude --dangerously-skip-permissions";

/// Raises this process's soft limit of open files, once, as far as 4096
/// (within its hard limit). Each world holds its database's files and its
/// git's pipes, and worlds run at once (`each`, `at_once!`): under launchd's
/// default of 256, which the daemon's gate runs with, the suite ran out
/// (factorium#98). The limit is the suite's own, not its caller's shell's.
#[allow(unsafe_code)]
fn open_files_enough() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        // SAFETY: getrlimit and setrlimit only read and write `limit`.
        if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } != 0 {
            return;
        }
        let want = limit.rlim_max.min(4096);
        if limit.rlim_cur < want {
            limit.rlim_cur = want;
            // SAFETY: as above.
            let raised = unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limit) };
            assert_eq!(raised, 0, "raising the open-files limit to {want}");
        }
    });
}

/// What a template clone's config names its origin by: each world's copy
/// names its own remote there instead.
const TEMPLATE_REMOTE: &str = "factorium-template-remote";

/// The repo every scenario starts from, made once per run: a bare remote
/// whose main holds a factorium.toml whose fast gate is red while `RED`
/// exists and whose slow gate is red while `SLOWRED` exists. Under nextest
/// each test is a process of its own: the run's processes share the one
/// the first of them made (`NEXTEST_RUN_ID`), not each make its own.
fn template() -> &'static Path {
    static T: OnceLock<PathBuf> = OnceLock::new();
    T.get_or_init(|| {
        let root = std::env::temp_dir().join("factorium-template");
        let run = std::env::var("NEXTEST_RUN_ID").unwrap_or_else(|_| Uuid::now_v7().to_string());
        let t = root.join(&run);
        if t.exists() {
            return t;
        }
        let made = root.join(format!("{run}.{}", Uuid::now_v7()));
        make_template(&made);
        // Another process of the run may have made it first: theirs is kept.
        if std::fs::rename(&made, &t).is_err() {
            assert!(t.exists(), "the run's template is at {}", t.display());
            let _ = std::fs::remove_dir_all(&made);
        }
        t
    })
}

/// Makes the template at `t`: [`template`]'s remote and a clone of it, and
/// the same again with the remote holding `proving` at main, as `checkout
/// add` leaves a repo it put on the list.
fn make_template(t: &Path) {
    let work = t.join("work");
    std::fs::create_dir_all(&work).unwrap();
    make_home(t);
    let git = |dir: &Path, args: &[&str]| git_of(t, dir, args);
    git(&work, &["init", "--quiet", "--template=", "-b", "main"]).unwrap();
    std::fs::write(work.join("README"), "a repo\n").unwrap();
    std::fs::write(
        work.join("factorium.toml"),
        "[gate]\nfast = \"test ! -e RED\"\nslow = \"test ! -e SLOWRED\"\n\n[cut]\nsteps = [\"echo $FACTORIUM_VERSION > VERSION\"]\nformula = \"web\"\n",
    )
    .unwrap();
    git(&work, &["add", "."]).unwrap();
    git(&work, &["commit", "--quiet", "-m", "start"]).unwrap();
    git(t, &["clone", "--quiet", "--template=", "--bare", "work", "remote.git"]).unwrap();
    git(t, &["clone", "--quiet", "--template=", "remote.git", "clone"]).unwrap();
    let config = t.join("clone/.git/config");
    let text = std::fs::read_to_string(&config).unwrap();
    let url = |l: &str| {
        if l.trim_start().starts_with("url = ") { format!("\turl = {TEMPLATE_REMOTE}") } else { l.to_string() }
    };
    std::fs::write(&config, text.lines().map(url).collect::<Vec<_>>().join("\n") + "\n").unwrap();
    // Its proving made in the remote: `checkout add` fetches it into the clone.
    let proving = t.join("proving");
    copy_tree(&t.join("remote.git"), &proving.join("remote.git"));
    copy_tree(&t.join("clone"), &proving.join("clone"));
    git(&proving.join("remote.git"), &["branch", "proving", "main"]).unwrap();
}

/// Copies the tree at `from` to `to`, in-process: a scenario's repos are
/// copies of the template's, made without a program per repo (factorium#98).
fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let (src, dst) = (entry.path(), to.join(entry.file_name()));
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            copy_tree(&src, &dst);
        } else if kind.is_symlink() {
            std::os::unix::fs::symlink(std::fs::read_link(&src).unwrap(), &dst).unwrap();
        } else {
            std::fs::copy(&src, &dst).unwrap();
        }
    }
}

pub struct World {
    pub dir: PathBuf,
    /// The database every run of it opens.
    pub db: PathBuf,
    pub clock: Arc<ManualClock>,
    pub host: Arc<FakeHost>,
    pub app: App,
    /// Where each tick ended: the last event's `seq` then (a line's trace).
    pub ticks: Mutex<Vec<i64>>,
}

#[allow(clippy::new_without_default)]
impl World {
    pub fn new() -> World {
        World::on("factorium.db")
    }

    /// A scenario that interprets local times in Tokyo.
    pub fn tokyo() -> World {
        let w = World::new();
        *w.host.utc_offset.lock().unwrap() = 9 * 3600;
        w
    }

    /// A world whose database is the file `name` in its data directory.
    pub fn on(name: &str) -> World {
        open_files_enough();
        let dir = std::env::temp_dir().join("factorium-scenarios").join(Uuid::now_v7().to_string());
        std::fs::create_dir_all(dir.join("repos")).unwrap();
        let clock = Arc::new(ManualClock::new(1_800_000_000_000));
        let reading = Reading {
            cpu_busy: 10,
            cpu_over_ms: 0,
            cores: 18,
            load: 0,
            memory_free: 60,
            memory_used_mib: 0,
            disk_free: 500 * GIB,
        };
        let host = Arc::new(FakeHost::at(&dir, clock.clone(), reading));
        let db = dir.join("data").join(name);
        let app = App::open(&db, "owner", host.clone()).unwrap();
        World { dir, db, clock, host, app, ticks: Mutex::default() }
    }

    /// Where the App keeps what it keeps beside the database.
    pub fn data(&self) -> Data {
        Data::of(&self.db)
    }

    /// Another CLI run on the same database.
    pub fn run(&self) -> App {
        App::open(&self.db, "owner", self.host.clone()).unwrap()
    }

    /// A clone of its own remote; answers its path.
    pub fn repo(&self, name: &str) -> PathBuf {
        self.repo_from(template(), name)
    }

    /// A clone of its own remote, both copied from the template's at `from`.
    fn repo_from(&self, from: &Path, name: &str) -> PathBuf {
        let remote = self.dir.join("remotes").join(format!("{name}.git"));
        copy_tree(&from.join("remote.git"), &remote);
        // The template's clone, its origin this remote: as `git clone` of it makes.
        let path = self.dir.join("repos").join(name);
        copy_tree(&from.join("clone"), &path);
        let config = path.join(".git/config");
        let text = std::fs::read_to_string(&config).unwrap();
        assert!(text.contains(TEMPLATE_REMOTE), "the clone's origin is the template's remote: {text}");
        std::fs::write(&config, text.replace(TEMPLATE_REMOTE, &remote.to_string_lossy())).unwrap();
        path
    }

    /// A repo on the checkout list, with the usual branches: its remote
    /// holds `proving` already, as one put on the list does.
    pub async fn checkout(&self, name: &str) -> PathBuf {
        let path = self.repo_from(&template().join("proving"), name);
        self.app.checkout_add(name, &path, "main", "proving", None).await.unwrap();
        path
    }

    /// A kit of one Claude Code entry.
    pub async fn kit(&self) {
        self.kit_of(&[CLAUDE]).await;
    }

    /// stablehand keeping the commands `entries` (`engine=command[@model]`),
    /// walking those engines in that order, each on its `@model` if named
    /// (a word after the command's last `@`), and keeping an account of
    /// each (one named after its engine, bound here, where the test keeps
    /// none of it): its commands, as `stablehand command set` answers them.
    pub async fn kit_of(&self, entries: &[impl AsRef<str>]) -> Value {
        let (mut commands, mut ranks) = (Vec::new(), Vec::new());
        for e in entries {
            let (engine, rest) = e.as_ref().split_once('=').unwrap();
            let (command, rank) = match rest.rsplit_once('@') {
                Some((c, m)) if !m.contains(' ') => (c, format!("{engine}@{m}")),
                _ => (rest, engine.to_string()),
            };
            commands.push(format!("{engine}={command}"));
            ranks.push(rank);
        }
        let ranks: Vec<&str> = ranks.iter().map(String::as_str).collect();
        self.stablehand_keeps(&ranks);
        self.stablehand_commands(&commands)
    }

    /// stablehand keeping `commands` (`engine=command`; `engine=` drops
    /// one), as `stablehand command set` answers them; panics on one it
    /// refuses.
    pub fn stablehand_commands(&self, commands: &[impl AsRef<str>]) -> Value {
        let mut args = vec!["command", "set"];
        args.extend(commands.iter().map(AsRef::as_ref));
        let said = self.host.programs.stablehand.lock().unwrap().answer(&args, 0);
        assert!(said.ok, "stablehand keeps {args:?}: {}", said.out);
        serde_json::from_str(&said.out).unwrap()
    }

    /// stablehand walking `ranks` (`engine[@model,…]`) in this order,
    /// keeping an account of each engine it keeps none of yet: one named
    /// after its engine, bound here.
    pub fn stablehand_keeps(&self, ranks: &[&str]) {
        let mut sh = self.host.programs.stablehand.lock().unwrap();
        sh.order(ranks);
        for engine in ranks.iter().map(|r| r.split('@').next().unwrap()) {
            if !sh.accounts.values().any(|a| a.engine == *engine) {
                let home = factorium::host::Host::home(&*self.host).join("logins").join(engine);
                sh.own(engine, &home);
            }
        }
    }

    /// A checkout `web`, a kit of the one entry `kit`, and a worker at work
    /// on issue 1, titled `title`; answers the worker as the CLI lists it.
    pub async fn working(&self, kit: &str, title: &str) -> Value {
        self.checkout("web").await;
        self.kit_of(&[kit]).await;
        self.app.issue_add("web", title, "body", false, &[]).await.unwrap();
        self.tick().await;
        worker(&self.app).await
    }

    /// A kimi worker whose terminal opens at its shell's prompt.
    pub async fn at_shell(&self) -> Value {
        *self.host.programs.backend.opens_at_shell.lock().unwrap() = true;
        self.working("kimi=kimi", "t").await
    }

    /// The time on the world's clock, in milliseconds.
    pub fn app_now(&self) -> i64 {
        self.clock.now()
    }

    /// A tick with the lines' fetches ready to collect.
    pub async fn tick_fetched(&self) -> Tick {
        bounded("fetches ending", self.app.fetch_of_before_tick(|_| true)).await.unwrap();
        self.tick_alone().await
    }

    /// A tick, and while what it started beside the ticks holds a restart back, or makes idle
    /// work's work dir, once that ended, the tick that collects it: what they did, as one. Each tick's work beside the
    /// ticks is waited out: how each message typed went is then in its outbox.
    pub async fn tick(&self) -> Tick {
        let mut t = self.tick_fetched().await;
        bounded("what runs beside the ticks ending", self.app.held_ended()).await;
        while bounded("idle work's work dir", self.app.idle_made()).await || self.app.restart_held(false) {
            let n = self.tick_fetched().await;
            bounded("what runs beside the ticks ending", self.app.held_ended()).await;
            t.then(n);
        }
        t
    }

    /// The ticks that stack a landing and start its fast gate, each beside the ticks, and until
    /// that ended: the next tick lands it (factorium#231).
    pub async fn gated(&self) {
        let t = self.tick_stacked().await;
        assert!(t.landed.is_empty(), "the landing's gate runs beside the ticks: {t:?}");
        bounded("its gate ending", self.app.landing_motion(None).ended()).await;
    }

    /// The tick that starts a landing's stacking (its merge) beside the ticks, and once that
    /// ended, the one that stacks it and asks for its gate: what they did, as one.
    pub async fn tick_stacked(&self) -> Tick {
        let mut t = self.tick_fetched().await;
        while bounded("its merge ending", self.app.landing_motion(None).until_stacked()).await {
            t.then(self.tick_fetched().await);
        }
        t
    }

    /// Ticks, as the daemon ticks, until one lands or tells a red: a gate that ended is finished
    /// by the next tick, and its stack's push, beside the ticks, recorded by a later one. What
    /// they did, as one.
    pub async fn until_landed(&self) -> Tick {
        let mut t = self.tick_fetched().await;
        bounded("a landing", async {
            while t.landed.is_empty() {
                tokio::time::sleep(LOOK).await;
                t.then(self.tick_fetched().await);
            }
        })
        .await;
        t
    }

    /// Ticks, as the daemon ticks, the clock still, until `path` is there: what they did, as one.
    /// A landing's push, then its promotion's, run beside the ticks before the move that holds at
    /// `path` starts. Past [`super::STUCK`] it fails saying what each tick did and the events since.
    pub async fn ticks_to(&self, path: &Path) -> Tick {
        let said = self.said();
        let mut t = self.tick_said(&said).await;
        self.bounded_said(&path.display().to_string(), &said, async {
            while !path.exists() {
                tokio::time::sleep(LOOK).await;
                t.then(self.tick_said(&said).await);
            }
        })
        .await;
        t
    }

    /// A tick, and the one that takes up the start it began, once its worktree is made: what they
    /// did, as one.
    pub async fn tick_starts(&self) -> Tick {
        let t = starts(&self.app).await.unwrap();
        self.ticks.lock().unwrap().push(self.last_seq());
        t
    }

    /// A tick that begins a start, its worktree made: the next one takes it up. The watch's
    /// session is up by then, so what a scenario refuses after this meets the worker's.
    pub async fn begun(&self) {
        self.tick_alone().await;
        assert!(bounded("a start's worktree", self.app.start_made()).await, "a start is under way");
    }

    /// One tick, as the daemon ticks.
    pub async fn tick_alone(&self) -> Tick {
        let t = self.app.tick().await.unwrap();
        self.ticks.lock().unwrap().push(self.last_seq());
        t
    }

    /// Move past each blocking wait as it begins, even when the app
    /// holds the scenario's own thread.
    pub fn pass_waits(&self) {
        self.clock.on_wait(|clock, until| clock.advance(until - clock.now()));
    }

    /// Another brew's install of `program`, a formula's one, has it off PATH; it ends, linking it, as
    /// the app first waits on the clock, and each later wait passes.
    pub fn installed_at_the_first_wait(&self, program: &'static str) {
        unlinked(&self.dir, program);
        let lock = Mutex::new(Some(installing(&self.dir, program)));
        self.host.missing.lock().unwrap().push(program.into());
        let (root, host) = (self.dir.clone(), Arc::downgrade(&self.host));
        self.clock.on_wait(move |clock, until| {
            if lock.lock().unwrap().take().is_some() {
                link_bin(&root, program, clock.now());
                host.upgrade().unwrap().missing.lock().unwrap().retain(|m| m != program);
            }
            clock.advance(until - clock.now());
        });
    }

    pub fn advance(&self, minutes: i64) {
        self.clock.advance(minutes * 60_000);
    }

    pub fn terminal(&self, handle: &str) -> Terminal {
        self.host.programs.backend.terminals.lock().unwrap()[handle].clone()
    }

    /// Runs doctor, as another process on its database, each time one
    /// terminal's close is asked and has not yet taken; answers what each
    /// run found, oldest first.
    pub fn doctor_while_closing(&self) -> Arc<Mutex<Vec<Value>>> {
        let found = Arc::new(Mutex::new(Vec::new()));
        let (db, host, into) = (self.db.clone(), Arc::downgrade(&self.host), found.clone());
        self.host.programs.backend.on(BackendCall::Close, move |_: &str| {
            let (db, host) = (db.clone(), host.upgrade().unwrap());
            let doctor = std::thread::spawn(move || {
                let app = App::open(&db, "owner", host).unwrap();
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                rt.block_on(app.doctor()).unwrap()
            });
            into.lock().unwrap().push(doctor.join().unwrap());
        });
        found
    }

    pub fn set_screen(&self, handle: &str, lines: &[&str]) {
        let mut t = self.host.programs.backend.terminals.lock().unwrap();
        t.get_mut(handle).unwrap().screen = lines.iter().map(|l| l.to_string()).collect();
    }

    /// Its harness opens a dialog of its own, showing `lines`.
    pub fn open_dialog(&self, handle: &str, lines: &[&str]) {
        let mut t = self.host.programs.backend.terminals.lock().unwrap();
        let term = t.get_mut(handle).unwrap();
        (term.dialog, term.screen) = (true, lines.iter().map(|l| l.to_string()).collect());
    }

    pub fn kill_terminal(&self, handle: &str) {
        self.host.programs.backend.terminals.lock().unwrap().get_mut(handle).unwrap().alive = false;
    }

    /// The terminals the backend holds in `worktree`, not closed, their program running or not.
    pub fn terminals_in(&self, worktree: &Path) -> Vec<String> {
        let t = self.host.programs.backend.terminals.lock().unwrap();
        t.iter().filter(|(_, t)| t.worktree == worktree && !t.closed).map(|(h, _)| h.clone()).collect()
    }

    /// Runs git in `dir` as the world's host runs it.
    pub fn git(&self, dir: &Path, args: &[&str]) -> Result<String, String> {
        git_of(&self.dir, dir, args)
    }

    /// Commits `file` with `text` in a worktree.
    pub fn commit(&self, dir: &Path, file: &str, text: &str) {
        if let Some((parent, _)) = file.rsplit_once('/') {
            std::fs::create_dir_all(dir.join(parent)).unwrap();
        }
        std::fs::write(dir.join(file), text).unwrap();
        self.git(dir, &["add", "-A"]).unwrap();
        self.git(dir, &["commit", "--quiet", "-m", &format!("write {file}")]).unwrap();
    }

    /// The remote's tip of `branch` of repo `name`.
    pub fn remote_tip(&self, name: &str, branch: &str) -> String {
        self.git(&self.dir.join("remotes").join(format!("{name}.git")), &["rev-parse", branch]).unwrap()
    }
}

/// How long a fixture [`World::holds`] starts lives at most, in 20ms
/// steps: two minutes, well above any scenario's run.
const HOLD_STEPS: u32 = 6000;

impl World {
    /// A shell line that touches `dir/started`, then holds until
    /// `dir/release` is there (exit 0). It also ends, with exit 1, once `dir`
    /// is gone (the world dropped, on a panic too) or after two minutes (the
    /// test binary killed): what a scenario starts never outlives it.
    /// Makes `dir`.
    pub fn holds(&self, dir: &Path) -> String {
        std::fs::create_dir_all(dir).unwrap();
        let d = dir.display();
        format!(
            "touch {d}/started; i=0; while [ -d {d} ] && [ $i -lt {HOLD_STEPS} ]; do \
             [ -e {d}/release ] && exit 0; sleep 0.02; i=$((i+1)); done; exit 1"
        )
    }
}

impl Drop for World {
    fn drop(&mut self) {
        self.keep_heavy_trace();
        self.keep_line_trace();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Runs `case` for each of `inputs` at once, each on a thread and runtime of
/// its own: a scenario that goes through several worlds takes as long as its
/// slowest one, not their sum (factorium#98). Answers what each answered,
/// in order; a case's panic is the scenario's.
pub fn each<I: Send, T: Send, F: Future<Output = T>>(
    inputs: impl IntoIterator<Item = I>,
    case: impl Fn(I) -> F + Sync,
) -> Vec<T> {
    std::thread::scope(|s| {
        let case = &case;
        let running: Vec<_> = inputs.into_iter().map(|i| s.spawn(move || block_on(case(i)))).collect();
        running.into_iter().map(|r| r.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))).collect()
    })
}

/// [`World::tick_starts`] of `app`, or why one of its ticks failed.
pub async fn starts(app: &App) -> Answer<Tick> {
    let mut t = app.tick().await?;
    if bounded("a start's worktree", app.start_made()).await {
        t.then(app.tick().await?);
    }
    Ok(t)
}

/// Runs `f` to its end on a runtime of its own, as a `#[tokio::test]` does.
pub fn block_on<T>(f: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(f)
}

pub fn refused(answer: Answer, code: &str) {
    match answer {
        Err(r) => assert_eq!(r.code, code, "{r}"),
        Ok(v) => panic!("expected {code}, got {v}"),
    }
}

/// A factorium binary as a scenario has one: it answers `doctor` on the
/// SQLite file `--db` names, and notes each database it was run on in
/// `proved` beside it.
pub const OPENS: &str = r#"#!/bin/sh
echo "$2" >> "$(dirname "$0")/proved"
[ "$(head -c 15 "$2")" = 'SQLite format 3' ] || { echo "not a database: $2"; exit 1; }
echo '{"findings": []}'
"#;

/// One that needs a newer database than this host's: a column its store
/// lacks, as 0.1.42 needed `taken_over` (factorium#141).
pub const NEEDS_NEWER: &str = r#"#!/bin/sh
echo "$2" >> "$(dirname "$0")/proved"
grep -q 'handed_back INTEGER' "$2" || { echo 'Error: no such column: handed_back'; exit 1; }
"#;

/// One that opens the database, and may not be run after (no longer
/// executable): what an exec of it meets.
pub const OPENS_ONCE: &str = r#"#!/bin/sh
chmod -x "$0"
echo '{"findings": []}'
"#;

/// The databases the binary of `formula`'s `version` was run on, oldest first.
pub fn proved(w: &World, formula: &str, version: &str) -> Vec<PathBuf> {
    let at = w.dir.join("brew/Cellar").join(formula).join(version).join("bin/proved");
    std::fs::read_to_string(at).unwrap_or_default().lines().map(PathBuf::from).collect()
}

/// Writes `script` at `path` as a program.
pub fn program(path: &Path, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, script).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

impl World {
    /// Makes the daemon `app` run as version 0.0.9 of `formula`, as
    /// Homebrew installs it, a binary that [`OPENS`] the database; answers
    /// the link Homebrew keeps to it.
    pub fn running_as(&self, app: &App, formula: &str) -> PathBuf {
        let (bin, link) = self.installed(formula);
        app.runs_as(&bin);
        link
    }

    /// Installs version 0.0.9 of `formula` as Homebrew does, a binary that
    /// [`OPENS`] the database; answers it (canonical) and Homebrew's link to it.
    pub fn installed(&self, formula: &str) -> (PathBuf, PathBuf) {
        let bin = self.dir.join("brew/Cellar").join(formula).join("0.0.9/bin/factorium");
        program(&bin, OPENS);
        let opt = self.dir.join("brew/opt").join(formula);
        std::fs::create_dir_all(opt.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(bin.parent().unwrap().parent().unwrap(), &opt).unwrap();
        super::link_bin(&self.dir, formula, self.clock.now());
        self.host.programs.brew.lock().unwrap().installed.insert(formula.into(), "0.0.9".into());
        (bin.canonicalize().unwrap(), opt.join("bin/factorium"))
    }

    /// The binary that `formula`'s next cut installs is `script`: as
    /// Homebrew copies it from the version installed.
    pub fn next_binary(&self, formula: &str, script: &str) {
        program(&self.dir.join("brew/Cellar").join(formula).join("0.0.9/bin/factorium"), script);
    }

    /// Homebrew links `formula` 0.1.0, by hand, its binary `script`.
    pub fn links_newer(&self, formula: &str, script: &str) {
        self.links_version(formula, "0.1.0", script);
    }

    /// Ticks until doctor names the swap to factorium `version`, linked, as held: what it says holds it.
    pub async fn swap_held(&self, version: &str) -> String {
        let key = format!("daemon:swap-held:{version}");
        bounded("the linked binary proves, and its swap is held", async {
            loop {
                assert_eq!(self.tick_alone().await.restart, None, "the swap waits");
                if let Some(f) = self.finding(&key).await {
                    return f["what"].as_str().unwrap().to_string();
                }
                tokio::time::sleep(LOOK).await;
            }
        })
        .await
    }

    /// What holds back a swap to a newer factorium linked now, as [`World::swap_held`] names it;
    /// the daemon's own binary is linked again after, and nothing swaps.
    pub async fn holds_a_swap(&self) -> String {
        self.running_as(&self.app, "factorium");
        self.links_newer("factorium", OPENS);
        let what = self.swap_held("0.1.0").await;
        self.links_version("factorium", "0.0.9", OPENS);
        what
    }

    /// Homebrew links `version` of `formula`, a binary that is `script`.
    pub fn links_version(&self, formula: &str, version: &str, script: &str) {
        let keg = self.dir.join("brew/Cellar").join(formula).join(version);
        program(&keg.join("bin/factorium"), script);
        let opt = self.dir.join("brew/opt").join(formula);
        std::fs::remove_file(&opt).unwrap();
        std::os::unix::fs::symlink(&keg, &opt).unwrap();
    }
}

/// Runs `f` on another App on database `db` and `host`, as another
/// process would, on a thread of its own; answers what it answers, or
/// how it died.
pub fn another<T, F, Fut>(db: &Path, host: &Arc<FakeHost>, f: F) -> std::thread::Result<T>
where
    T: Send + 'static,
    F: FnOnce(App) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = T>,
{
    let (db, host) = (db.to_path_buf(), host.clone());
    let run = std::thread::spawn(move || {
        let app = App::open(&db, "owner", host).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(f(app))
    });
    run.join()
}
