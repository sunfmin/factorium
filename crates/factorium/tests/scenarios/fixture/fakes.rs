//! The machine a scenario runs on. Git is real. To add a stand-in, write one
//! module implementing StandIn and add one line to registry! below. Scenarios
//! and the truefit driver share the same names, faults and instances.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use factorium::host::tmp::Holders;
use factorium::host::{Clock, Followed, Git, Host, ManualClock, Proc, Programs, Reading, Said, SessionRan, System};

/// A call may re-enter the program. Take the hook and drop the lock before running it.
type During = Option<Box<dyn FnOnce() + Send>>;

trait StandIn: Send + Sync {
    fn run(&self, host: &FakeHost, args: &[&str], env: &[(&str, &str)]) -> Said;
    fn set_fault(&self, name: &str, on: bool);

    fn takes(&self, _: &[&str]) -> Option<Duration> {
        None
    }
    fn follow(&self, _: &[&str]) -> Box<dyn Followed> {
        panic!("this program has no listeners")
    }
    fn session(&self, _: &[&str], _: Duration, _: &dyn Fn(u32), _: &dyn Fn() -> bool) -> Option<SessionRan> {
        None
    }
    /// What a kept run of it runs, a real process: `sh`'s arguments.
    fn kept(&self, _: &[&str]) -> Option<Vec<String>> {
        None
    }
}

/// Aliases of one program share its state and its fault switches.
pub struct Entry {
    pub names: &'static [&'static str],
    faults: &'static [&'static str],
    get: fn(&Registry) -> &dyn StandIn,
}

macro_rules! registry {
    ($($module:ident: $ty:ty, $file:literal, $faults:ident => $($name:literal)|+;)+) => {
        $(#[path = $file] pub mod $module;)+

        #[derive(Default)]
        pub struct Registry {
            $(pub $module: $ty,)+
        }

        pub const PROGRAMS: &[Entry] = &[$(Entry {
            names: &[$($name,)+],
            faults: &$module::$faults,
            get: |registry| &registry.$module,
        },)+];
    };
}

impl Registry {
    fn lookup(&self, program: &str) -> Option<&dyn StandIn> {
        PROGRAMS.iter().find(|p| p.names.contains(&program)).map(|p| (p.get)(self))
    }

    /// The same fault names for scenarios and TRUEFIT_FAULT.
    pub fn fault(&self, name: &str, on: bool) {
        let entry = PROGRAMS
            .iter()
            .find(|p| p.faults.contains(&name))
            .unwrap_or_else(|| panic!("unknown stand-in fault {name}"));
        (entry.get)(self).set_fault(name, on);
    }
}

registry! {
    backend: backend::FakeBackend, "backend.rs", BACKEND_FAULTS => "factorium-orca" | "factorium-rex";
    brew: Mutex<brew::FakeBrew>, "brew.rs", BREW_FAULTS => "brew";
    stablehand: Mutex<stablehand::FakeStablehand>, "stablehand.rs", STABLEHAND_FAULTS => "stablehand";
    slimfit: Mutex<slimfit::FakeSlimfit>, "slimfit.rs", SLIMFIT_FAULTS => "slimfit";
    rolesmith: Mutex<rolesmith::FakeRolesmith>, "rolesmith.rs", ROLESMITH_FAULTS => "rolesmith";
    launchd: Mutex<launchd::FakeLaunchd>, "launchd.rs", LAUNCHCTL_FAULTS => "launchctl";
    lark: Mutex<lark::FakeLark>, "lark.rs", LARK_FAULTS => "lark-cli";
    lightbox: Mutex<lightbox::FakeLightbox>, "lightbox.rs", LIGHTBOX_FAULTS => "lightbox";
    log: Mutex<log::FakeLog>, "log.rs", LOG_FAULTS => "log";
    pmset: Mutex<pmset::FakePmset>, "pmset.rs", PMSET_FAULTS => "pmset";
}

/// The value after `--name` in `args`.
fn flag<'a>(args: &[&'a str], name: &str) -> &'a str {
    args.iter().position(|a| *a == name).and_then(|i| args.get(i + 1)).copied().unwrap_or_default()
}

/// The machine as a scenario has it.
pub struct FakeHost {
    pub programs: Registry,
    pub reading: Mutex<Reading>,
    pub procs: Mutex<Vec<Proc>>,
    /// A process listing that has to run beside the ticks, as on a real machine.
    pub slow_procs: Mutex<bool>,
    /// Runs each time the processes are read, as every tick does.
    pub reading_procs: Mutex<Option<Box<dyn FnMut() + Send>>>,
    /// Every process asked to end, oldest first; only those of `real` are signalled, as the
    /// other pids of `procs` are made up.
    pub terminated: Mutex<Vec<u32>>,
    /// The pids of `procs` the scenario started itself.
    pub real: Mutex<Vec<u32>>,
    /// Runs each time the shared temporary directory is named for a read, as a measured run's
    /// start and end read it: one that blocks stands for a read that takes minutes.
    pub reading_tmp: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    /// What `lsof` answers of the shared temporary directory, read as a measured run ends: each
    /// process and the entry it holds, or why it cannot be told. Unset, no process holds any.
    pub holders: Mutex<Option<Arc<dyn Fn() -> Holders + Send + Sync>>>,
    /// Programs not found on PATH.
    pub missing: Mutex<Vec<String>>,
    /// Every program run, as `program args…`, oldest first.
    pub ran: Mutex<Vec<String>>,
    /// While set, this process reads as gone too: what a later process sees
    /// of one of its runs that died.
    pub gone: Mutex<bool>,
    /// The pids that read as alive beside this process.
    pub running: Mutex<Vec<u32>>,
    /// How far the host's local time is ahead of UTC, seconds.
    pub utc_offset: Mutex<i64>,
    /// The app's one clock: only the scenario moves it.
    pub clock: Arc<ManualClock>,
    pub(super) root: PathBuf,
}

impl FakeHost {
    /// The machine of the world at `root`, its home made, its clock and its
    /// reading as given, nothing else on it yet.
    pub fn at(root: &Path, clock: Arc<ManualClock>, reading: Reading) -> FakeHost {
        make_home(root);

        FakeHost {
            programs: Registry::default(),
            reading: Mutex::new(reading),
            procs: Mutex::default(),
            slow_procs: Mutex::default(),
            reading_procs: Mutex::default(),
            terminated: Mutex::default(),
            real: Mutex::default(),
            reading_tmp: Mutex::default(),
            holders: Mutex::default(),
            missing: Mutex::default(),
            ran: Mutex::default(),
            gone: Mutex::default(),
            running: Mutex::default(),
            utc_offset: Mutex::new(0),
            clock,
            root: root.to_path_buf(),
        }
    }

    fn called(&self, program: &str, args: &[&str]) -> Option<&dyn StandIn> {
        self.ran.lock().unwrap().push(format!("{program} {}", args.join(" ")));
        self.programs.lookup(program).filter(|_| self.found(program))
    }
}

impl Programs for FakeHost {
    fn run_with_input(&self, program: &str, args: &[&str], _: Duration, input: String) -> Option<Said> {
        let p = self.called(program, args)?;
        assert_eq!((program, flag(args, "--content")), ("lark-cli", "-"));
        let args = args.iter().map(|a| if *a == "-" { input.as_str() } else { *a }).collect::<Vec<_>>();
        Some(p.run(self, &args, &[]))
    }

    fn run_within(&self, program: &str, args: &[&str], limit: Duration) -> Option<Said> {
        if self.programs.lookup(program).and_then(|p| p.takes(args)).is_some_and(|t| t > limit) {
            self.ran.lock().unwrap().push(format!("{program} {}", args.join(" ")));
            std::thread::sleep(limit);
            return None;
        }
        Some(self.run(program, args))
    }

    fn run(&self, program: &str, args: &[&str]) -> Said {
        self.run_env(program, args, &[])
    }

    fn run_env(&self, program: &str, args: &[&str], env: &[(&str, &str)]) -> Said {
        match self.called(program, args) {
            Some(p) => p.run(self, args, env),
            None => Said { ok: false, out: String::new(), err: format!("{program}: not found") },
        }
    }

    fn found(&self, program: &str) -> bool {
        !self.missing.lock().unwrap().iter().any(|m| m == program)
    }

    fn follow(&self, program: &str, args: &[&str]) -> Box<dyn Followed> {
        self.called(program, args).expect("a listener program").follow(args)
    }

    fn run_kept(
        &self,
        program: &str,
        args: &[&str],
        kept: &Path,
        limit: Duration,
        started: &dyn Fn(u32),
        stop: &dyn Fn() -> bool,
    ) -> SessionRan {
        let Some(sh) = self.programs.lookup(program).and_then(|p| p.kept(args)) else {
            return self.run_session(program, args, limit, started, stop);
        };
        self.called(program, args);
        let sh: Vec<_> = sh.iter().map(String::as_str).collect();
        System.run_kept("sh", &sh, kept, limit, started, stop)
    }

    fn run_session(
        &self,
        program: &str,
        args: &[&str],
        limit: Duration,
        started: &dyn Fn(u32),
        stop: &dyn Fn() -> bool,
    ) -> SessionRan {
        let Some(p) = self.called(program, args) else {
            return SessionRan { spawn_err: Some(format!("{program}: not found")), ..Default::default() };
        };
        p.session(args, limit, started, stop).unwrap_or_else(|| {
            let said = p.run(self, args, &[]);
            SessionRan { code: Some(if said.ok { 0 } else { 1 }), said, ..Default::default() }
        })
    }
}

impl Host for FakeHost {
    fn programs(&self) -> &dyn Programs {
        self
    }
    fn reading(&self) -> Reading {
        *self.reading.lock().unwrap()
    }
    fn processes_now(&self) -> Option<Vec<Proc>> {
        (!*self.slow_procs.lock().unwrap()).then(|| self.processes())
    }
    fn processes(&self) -> Vec<Proc> {
        if let Some(during) = &mut *self.reading_procs.lock().unwrap() {
            during();
        }
        self.procs.lock().unwrap().clone()
    }
    fn alive(&self, pid: u32) -> bool {
        (pid == std::process::id() && !*self.gone.lock().unwrap()) || self.running.lock().unwrap().contains(&pid)
    }
    fn terminate(&self, pid: u32) -> bool {
        self.terminated.lock().unwrap().push(pid);
        !self.real.lock().unwrap().contains(&pid) || factorium::host::procs::terminate(pid)
    }
    fn home(&self) -> PathBuf {
        home(&self.root)
    }
    fn clock(&self) -> Arc<dyn Clock> {
        self.clock.clone()
    }
    fn utc_offset(&self, _at: i64) -> i64 {
        *self.utc_offset.lock().unwrap()
    }
    fn path(&self) -> Vec<PathBuf> {
        vec![self.root.join("brew/bin")]
    }
    fn tmp(&self) -> PathBuf {
        let during = self.reading_tmp.lock().unwrap().clone();
        if let Some(during) = during {
            during();
        }
        self.root.join("tmp")
    }
    fn holders(&self, _: &Path) -> Holders {
        let answer = self.holders.lock().unwrap().clone();
        answer.map_or_else(|| Ok(Vec::new()), |answer| answer())
    }
}

/// The home of the world at `root`: as a fresh host's, with no identity.
pub(super) fn home(root: &Path) -> PathBuf {
    root.join("home")
}

/// Makes the home of the world at `root`. Its git config turns off git's
/// automatic maintenance, which each fetch, commit and merge would otherwise
/// start as one more process, left running detached (factorium#98), and
/// lets git reach only local paths: a scenario's origin that names a host
/// (`git@example.com:…`) is refused at once, as one that cannot be
/// reached, instead of waiting out ssh's connect timeout (458s of one
/// scenario's wall time, measured 2026-11-26).
pub(super) fn make_home(root: &Path) {
    std::fs::create_dir_all(home(root)).unwrap();
    let config = "[maintenance]\n\tauto = false\n[protocol]\n\tallow = never\n[protocol \"file\"]\n\tallow = always\n";
    std::fs::write(home(root).join(".gitconfig"), config).unwrap();
}

/// git in `dir` as the host of the world at `root` runs it: with its home,
/// which holds no config — a fresh host, with no identity of its own.
pub(super) fn git_of(root: &Path, dir: &Path, args: &[&str]) -> Result<String, String> {
    Git::new(home(root), dir).run(args)
}
