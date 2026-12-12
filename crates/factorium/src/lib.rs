//! factorium's one entry. Every CLI command is one method of [`App`], and
//! the daemon's tick is one too; the binary only parses arguments into a
//! call and prints the answer as JSON. Scenarios drive `App` the same way,
//! so what they see is what the CLI prints.

mod accounts;
mod answers;
mod apart;
mod beside;
mod changes;
mod daemon;
mod data;
mod decided;
mod doctor;
mod duplicates;
mod feishu;
mod follows;
mod gate;
mod goals;
mod heavy;
mod idle;
mod issues;
mod kept;
mod life;
mod line;
mod listeners;
mod load;
mod lock;
mod moved;
mod needs;
mod notices;
mod outage;
mod owner;
mod owner_chat;
mod pick;
mod probe;
mod service;
mod session;
mod spent;
mod swap;
mod told;
mod upgrade;
mod waiting;
mod watch;
mod work;
mod workdir;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use factorium_domain::checkout::Checkout;
use factorium_domain::declared::{self, Declared};
use factorium_domain::fits;
use factorium_domain::settings::{HostSettings, Settings, settings_id};
use factorium_domain::tracker::{Rows, TRACKER};
use factorium_domain::{checkout::Checkouts, checkout_id};
use factorium_host::{Git, Host};
use factum::{Aggregate, By, Command, Engine, Model, StreamId, Submission, Uuid, Value};
use factum_sqlite::SqliteStore;
use serde::Serialize;
use serde::de::DeserializeOwned;

pub use apart::Apart;
pub use daemon::{Tick, handed_lock};
pub use data::{Data, LineDir};
pub use doctor::Audience;
pub use duplicates::Distinct;
pub use factorium_domain::goal::Part;
pub use factorium_host as host;
pub use feishu::Feishu;
pub use goals::Share;
pub use heavy::Exclusive;
pub use session::{Caller, DB_ENV};
pub use work::Filing;
pub(crate) use work::{Live, Want};

/// What a command answers instead of its answer: a code a script can match
/// and a sentence a person can read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Refusal {
    pub code: String,
    pub message: String,
}

impl Refusal {
    pub fn new(code: &str, message: impl Into<String>) -> Refusal {
        Refusal { code: code.into(), message: message.into() }
    }
}

impl Refusal {
    /// Whether the store itself failed, or what it holds does not read: no one checkout's error.
    fn of_store(&self) -> bool {
        matches!(self.code.as_str(), "store" | "bad_state" | "bad_row")
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl From<factum::Error> for Refusal {
    fn from(e: factum::Error) -> Refusal {
        match e {
            factum::Error::Rejected(r) => Refusal { code: r.code, message: r.message },
            // The store failed to read or write, or what it holds does not
            // fold: the daemon's watch hears of it outside the store.
            other => Refusal::new("store", other.to_string()),
        }
    }
}

pub type Answer<T = Value> = Result<T, Refusal>;

/// The state `state` of `stream`: `null`, a stream with no events yet, is
/// its default; one that does not read as `S` is refused (`bad_state`),
/// never answered as new.
fn read_state<S: DeserializeOwned + Default>(stream: &StreamId, state: Value) -> Answer<S> {
    if state.is_null() {
        return Ok(S::default());
    }
    serde_json::from_value(state).map_err(|e| {
        Refusal::new("bad_state", format!("the {} state of {stream} does not read: {e}", stream.aggregate))
    })
}

fn fail(code: &str) -> impl Fn(String) -> Refusal + '_ {
    move |m| Refusal::new(code, m)
}

/// Where the database lives, as `--db`'s help says: agent-cli-runtime's
/// [`store_path`](agent_cli_runtime::store_path), the rule's one home, with
/// `var` reading the environment (`std::env::var_os`) and `HOME` the home
/// directory; refused `no_store_path` when neither `--db`, [`DB_ENV`],
/// `XDG_DATA_HOME` nor `HOME` says.
pub fn store(db: &agent_help::Db, var: impl Fn(&str) -> Option<std::ffi::OsString>) -> Answer<PathBuf> {
    let home = var("HOME").map(PathBuf::from);
    let places = agent_cli_runtime::Places::read("factorium", var, home);
    agent_cli_runtime::store_path("factorium", db, &places).map_err(|r| Refusal::new(r.code(), r.message()))
}

/// Every aggregate, command and projection the engine runs: a new domain
/// command is registered here, beside the engine (docs/adr/0001).
fn model() -> Model {
    use factorium_domain::{
        checkout, daemon, decided, gate, goal, health, heavy, idle, issue, kit, line, notice, outbox, owner_chat,
        settings, stack, tracker, watch, worker,
    };
    Model::new()
        .aggregate::<checkout::Checkouts>()
        .command::<checkout::AddCheckout>()
        .command::<checkout::RemoveCheckout>()
        .command::<checkout::NameCheckoutRole>()
        .command::<checkout::TurnCheckoutIdle>()
        .aggregate::<issue::Issues>()
        .command::<issue::OpenIssue>()
        .command::<issue::EditIssue>()
        .command::<issue::BlockIssue>()
        .command::<issue::WaitForHuman>()
        .command::<issue::ReadyIssue>()
        .command::<issue::CloseIssue>()
        .command::<issue::TakeIssue>()
        .command::<issue::ReleaseIssue>()
        .command::<issue::ClaimIssue>()
        .command::<issue::UnclaimIssue>()
        .command::<issue::CommentIssue>()
        .command::<issue::NumberDecided>()
        .aggregate::<decided::Numbers>()
        .command::<decided::GiveNumbers>()
        .command::<decided::PlaceNumbers>()
        .aggregate::<worker::Workers>()
        .command::<worker::StartWorker>()
        .command::<worker::AskLanding>()
        .command::<worker::NoteDoneRefused>()
        .command::<worker::AskFinish>()
        .command::<worker::RedLanding>()
        .command::<worker::GreenLanding>()
        .command::<worker::Wait>()
        .command::<worker::Resume>()
        .command::<worker::Park>()
        .command::<worker::NoteMergeChecked>()
        .command::<worker::Unpark>()
        .command::<worker::EndWorker>()
        .command::<worker::NoteClosed>()
        .command::<worker::NoteSpent>()
        .command::<worker::NoteRoleTold>()
        .command::<worker::DeclareWait>()
        .command::<worker::OweComment>()
        .command::<worker::SeeComments>()
        .command::<health::Observe>()
        .aggregate::<gate::Gates>()
        .command::<gate::RecordGate>()
        .aggregate::<goal::GoalList>()
        .command::<goal::AddGoal>()
        .command::<goal::EditGoal>()
        .command::<goal::PutIssues>()
        .command::<goal::TakeIssues>()
        .command::<goal::DropGoal>()
        .aggregate::<line::Lines>()
        .command::<line::RecordLanding>()
        .command::<line::Promote>()
        .command::<line::RecordCut>()
        .command::<line::HoldLandings>()
        .command::<line::AwaitMutants>()
        .command::<line::RecordListing>()
        .command::<line::RecordMerge>()
        .aggregate::<stack::Stacks>()
        .command::<stack::StackLanding>()
        .command::<stack::GreenLayer>()
        .command::<stack::RedLayer>()
        .command::<stack::Unstack>()
        .command::<stack::LandStack>()
        .aggregate::<kit::Kits>()
        .command::<kit::MoveCommands>()
        .command::<kit::PinCheckout>()
        .command::<kit::LimitHarness>()
        .aggregate::<settings::HostSettings>()
        .command::<settings::SetSetting>()
        .command::<settings::SetText>()
        .command::<settings::DeclareResource>()
        .aggregate::<idle::Idles>()
        .command::<idle::RecordIdle>()
        .aggregate::<heavy::Heavy>()
        .command::<heavy::EnqueueHeavy>()
        .command::<heavy::StartHeavy>()
        .command::<heavy::EndHeavy>()
        .command::<heavy::NoteRun>()
        .command::<heavy::NoteRules>()
        .command::<heavy::NoteHalt>()
        .command::<heavy::NoteDown>()
        .aggregate::<daemon::Daemons>()
        .command::<daemon::StartDaemon>()
        .command::<daemon::NoteTick>()
        .command::<daemon::NoteRollback>()
        .command::<daemon::NoteSwap>()
        .command::<daemon::NoteUpgrade>()
        .command::<daemon::NoteRole>()
        .aggregate::<watch::Watches>()
        .command::<watch::StartWatch>()
        .command::<watch::EndWatch>()
        .command::<watch::LookNow>()
        .command::<watch::FileReport>()
        .command::<watch::NoteAdmission>()
        .command::<watch::SeeHuman>()
        .command::<watch::MarkDecidedRead>()
        .aggregate::<outbox::Outboxes>()
        .command::<outbox::GiveMessage>()
        .command::<outbox::TryMessage>()
        .command::<outbox::ShowMessages>()
        .command::<outbox::HoldTakenMessages>()
        .aggregate::<notice::NoticeLog>()
        .command::<notice::RecordSent>()
        .command::<notice::RecordFailed>()
        .command::<notice::RecordShown>()
        .command::<notice::CutDigest>()
        .command::<notice::RecordHeard>()
        .command::<notice::RecordListening>()
        .command::<notice::RecordFollow>()
        .command::<notice::QueueNotices>()
        .command::<notice::QueueReplace>()
        .aggregate::<owner_chat::OwnerChat>()
        .command::<owner_chat::KeepSaid>()
        .command::<owner_chat::StartTurn>()
        .command::<owner_chat::EndTurn>()
        .command::<owner_chat::OpenChat>()
        .command::<owner_chat::CloseChat>()
        .projection(tracker::Tracker)
}

/// What the daemon keeps between ticks and nowhere else: which of its heavy
/// jobs wait in the queue, and which this tick asked for.
#[derive(Default)]
struct Memory {
    queued: std::collections::BTreeSet<Uuid>,
    asked: std::collections::BTreeSet<Uuid>,
    /// The binary this process runs, and the Homebrew link to its formula.
    running: Option<(PathBuf, PathBuf)>,
    /// The binary this process runs (canonical), noted before an upgrade could move what its path names.
    exe: Option<PathBuf>,
    /// The binary a rollback went back from: a link that names it is not swapped to.
    refused: Option<PathBuf>,
    /// Whether a tick of this process went well; how many failed before one did.
    proven: bool,
    failed: u64,
    /// The kept binary to exec in place of this one, whose ticks all failed.
    fallback: Option<PathBuf>,
    /// What runs beside the ticks, each item as the kind of work it is ([`beside`]).
    beside: Vec<beside::Work>,
    /// Cached `backend` setting from the last `settings()` read.
    backend: Option<String>,
    /// The work dirs this process made that a job asked for since the last sweep
    /// ([`workdir`]): the sweep leaves them.
    work_dirs: std::collections::BTreeSet<PathBuf>,
    /// Whether this app ticks (the daemon's): the work dirs it makes are asked for tick by tick,
    /// not held until their job ends.
    ticks: bool,
    /// The backend's worktrees as this tick read them for the work dirs it asks for
    /// ([`workdir`]): read once a tick, at the first, cleared as the next starts.
    worktrees: Option<Vec<factorium_host::Listed>>,
    /// Each checkout's range whose mutants' listing a promotion went on past: slimfit found
    /// it owes no record, or its listing failed. A promotion waiting its turn does not list the
    /// same tip again.
    listed: std::collections::BTreeMap<String, (String, String)>,
    /// Each checkout whose fetch by the lines' pass failed, and why: its moves that read a tip
    /// are refused so.
    unfetched: std::collections::BTreeMap<String, String>,
    /// When the lines' pass last fetched each checkout whose line has no work (ms).
    quiet_fetched: std::collections::BTreeMap<String, i64>,
    /// The listeners for the owner's answers on Feishu, by the event each hears ([`listeners`]).
    listeners: std::collections::BTreeMap<&'static str, listeners::Listener>,
    /// When the owner's chat was last listed for messages no listener heard (ms).
    listed_at: Option<i64>,
    /// The linked binary not swapped to, as its proof failed, or none, and the version linked;
    /// for the tick to record.
    refusal: Option<factorium_domain::daemon::Swap>,
    /// The newest installs of a cut's formula this process ran ([`gate::Installed`]): a gate red
    /// on one of their programs missing as it ran is run again.
    installs: std::collections::VecDeque<gate::Installed>,
    /// Each role directory its last check found ready ([`needs`]): when it began, on what stamp.
    /// A start reads it, never rolesmith.
    roles: std::collections::BTreeMap<String, (i64, needs::Stamp)>,
}

/// The host's clock, as the engine reads it.
struct HostClock(Arc<dyn Host>);

impl factum::Clock for HostClock {
    fn now(&self) -> factum::Instant {
        factum::Instant(self.0.clock().now())
    }
}

/// What the repo `git` declares at `rev` (`factorium.toml`); none there, the defaults.
fn declared_at(git: &Git, rev: &str) -> Answer<Declared> {
    let text = git.file_at(rev, declared::FILE).map_err(fail("git"))?;
    declared::read(text.as_deref()).map_err(fail("bad_declaration"))
}

pub struct App {
    engine: Engine<SqliteStore>,
    before_submit: Option<Box<dyn Fn() + Send + Sync>>,
    /// The host's clock, the app's one: events, waits, idle work's limit, commits.
    clock: Arc<dyn factorium_host::Clock>,
    host: Arc<dyn Host>,
    /// The database it was opened on. Its directory holds the rest: briefs,
    /// worktrees of the lines, the watch's home, evidence.
    db: PathBuf,
    by: By,
    memory: std::sync::Mutex<Memory>,
    merge_checks: line::MergeChecks,
    proofs: Arc<factorium_host::proof::Proofs>,
    /// The heavy queue's rules it asks under: [`factorium_domain::heavy::RULES`], unless a
    /// scenario stands in for another version.
    rules: String,
}

impl App {
    /// Opens the database at `db`, making it if it is not there. `by` names
    /// who runs the commands, as the events record it.
    pub fn open(db: &Path, by: &str, host: Arc<dyn Host>) -> Answer<App> {
        // Absolute: sessions are told it, and they run in other directories.
        let db = std::path::absolute(db)
            .map_err(|e| Refusal::new("no_database", format!("cannot place {}: {e}", db.display())))?;
        let data = db.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
        std::fs::create_dir_all(&data)
            .map_err(|e| Refusal::new("no_database", format!("cannot make {}: {e}", data.display())))?;
        let store = SqliteStore::open(&db)
            .map_err(|e| Refusal::new("no_database", format!("cannot open {}: {e}", db.display())))?;
        let engine = Engine::new(Arc::new(store), Arc::new(model()), Arc::new(HostClock(host.clone())), by);
        Ok(App {
            engine,
            before_submit: None,
            clock: host.clock(),
            host,
            db,
            by: By::Principal(by.into()),
            memory: Default::default(),
            merge_checks: Default::default(),
            proofs: Default::default(),
            rules: factorium_domain::heavy::RULES.into(),
        })
    }

    /// An app of its own over this one's store and host, its commands
    /// recorded as this one's: for work beside the ticks that writes.
    fn alike(&self) -> Answer<App> {
        let By::Principal(by) = &self.by else { unreachable!("an app is opened by a principal") };
        Ok(App { rules: self.rules.clone(), ..App::open(&self.db, by, self.host.clone())? })
    }

    /// The same app, asking the heavy queue under the rules of `version`: a
    /// binary of another version, as a scenario has one.
    pub fn under_rules(mut self, version: &str) -> App {
        self.rules = version.into();
        self
    }

    fn now(&self) -> i64 {
        self.engine.now().0
    }

    /// Runs just before each command reaches the engine, so a scenario can
    /// interleave another writer between this app's read and its decision.
    pub fn on_submit(&mut self, run: impl Fn() + Send + Sync + 'static) {
        self.before_submit = Some(Box::new(run));
    }

    async fn submit<C: Command>(&self, params: impl Serialize) -> Answer<()> {
        self.decide::<C>(params).await.map(drop)
    }

    /// Submits command `C`; answers the events it recorded.
    async fn decide<C: Command>(&self, params: impl Serialize) -> Answer<Vec<factum::Event>> {
        let submission = Submission::new(C::NAME, params, Uuid::now_v7(), self.by.clone())?;
        if let Some(run) = &self.before_submit {
            run();
        }
        Ok(self.engine.submit(submission).await?.events)
    }

    /// The state of the stream `id` of aggregate `A`, as [`read_state`]
    /// reads it. A stored snapshot that does not read fails factum's fold
    /// first: refused as `store`, which the watch hears of.
    async fn state<A: Aggregate>(&self, id: Uuid) -> Answer<A::State>
    where
        A::State: DeserializeOwned + Default,
    {
        let stream = StreamId::new(A::NAME, id);
        read_state(&stream, self.engine.state(&stream).await?)
    }

    async fn rows<R: DeserializeOwned>(&self, rows: Rows<R>) -> Answer<Vec<R>> {
        self.engine.settle().await?;
        let found = self.engine.query(TRACKER, &rows.query).await?.into_iter().map(|(_, row)| row).collect();
        Rows::read(found).map_err(|e| Refusal::new("bad_row", e))
    }

    async fn settings(&self) -> Answer<Settings> {
        let s = self.state::<HostSettings>(settings_id()).await?;
        self.memory.lock().unwrap().backend = s.text(factorium_domain::settings::Text::Backend).map(str::to_string);
        Ok(s)
    }

    pub(crate) fn current_backend(&self) -> String {
        self.memory.lock().unwrap().backend.clone().unwrap_or_else(|| factorium_host::DEFAULT_BACKEND.to_string())
    }

    pub(crate) async fn refresh_backend(&self) -> String {
        let _ = self.settings().await;
        self.current_backend()
    }

    pub(crate) fn backend(&self) -> factorium_host::Backend<'_> {
        self.host.backend(&self.current_backend())
    }

    pub(crate) fn backend_of(&self, recorded: Option<&str>) -> factorium_host::Backend<'_> {
        self.host.backend(factorium_host::opened_on(recorded))
    }

    async fn checkout(&self, name: &str) -> Answer<Checkout> {
        let c = self.state::<Checkouts>(checkout_id(name)).await?;
        if c.listed { Ok(c) } else { Err(Refusal::new("no_checkout", format!("{name} is not on the list"))) }
    }

    /// The fits configured at the repo's root at `rev`, and whether the gate
    /// `declared` there runs each ([`fits::of`]).
    fn fits(&self, git: &Git, rev: &str, declared: &Declared) -> Vec<fits::Fitted> {
        fits::of(declared, |file| git.shown(rev, file))
    }

    fn data(&self) -> Data {
        Data::of(&self.db)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use factorium_domain::checkout::Checkout;

    fn stream() -> StreamId {
        StreamId::new("checkout", Uuid::nil())
    }

    #[test]
    fn a_state_of_no_events_yet_reads_as_its_default() {
        assert_eq!(read_state::<Checkout>(&stream(), Value::Null), Ok(Checkout::default()));
    }

    #[test]
    fn a_state_that_does_not_read_is_refused_naming_its_aggregate_stream_and_why() {
        let refused = read_state::<Checkout>(&stream(), serde_json::json!({ "name": 5 })).unwrap_err();
        assert_eq!(refused.code, "bad_state");
        let m = &refused.message;
        assert!(m.contains("checkout state") && m.contains(&stream().to_string()) && m.contains("integer `5`"), "{m}");
    }

    #[test]
    fn a_state_that_reads_is_answered() {
        let listed = Checkout { name: "web".into(), listed: true, ..Checkout::default() };
        let state = serde_json::to_value(&listed).unwrap();
        assert_eq!(read_state::<Checkout>(&stream(), state), Ok(listed));
    }
}
