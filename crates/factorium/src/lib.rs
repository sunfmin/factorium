//! factorium's one entry. Every CLI command is one method of [`App`], and
//! the daemon's tick is one too; the binary only parses arguments into a
//! call and prints the answer as JSON. Scenarios drive `App` the same way,
//! so what they see is what the CLI prints.

mod accounts;
mod answers;
mod beside;
mod changes;
mod daemon;
mod data;
mod decided;
mod doctor;
mod feishu;
mod filing;
mod gate;
mod goals;
mod heavy;
mod idle;
mod issues;
mod kept;
mod life;
mod line;
mod load;
mod lock;
mod moved;
mod needs;
mod notices;
mod owner;
mod owner_chat;
mod pick;
mod service;
mod session;
mod spent;
mod swap;
mod tmp;
mod watch;
mod work;
mod workdir;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use factorium_domain::checkout::Checkout;
use factorium_domain::declared::{self, Declared};
use factorium_domain::issue::Conversation;
use factorium_domain::settings::{HostSettings, Settings, settings_id};
use factorium_domain::tracker::{Rows, TRACKER};
use factorium_domain::{checkout::Checkouts, checkout_id};
use factorium_host::{Git, Host};
use factum::{Aggregate, By, Command, Engine, Model, StreamId, Submission, Uuid, Value};
use factum_sqlite::SqliteStore;
use serde::Serialize;
use serde::de::DeserializeOwned;

pub use daemon::{Tick, handed_lock};
pub use data::{Data, LineDir};
pub use doctor::Audience;
pub use factorium_domain::goal::Part;
pub use factorium_host as host;
pub use feishu::Feishu;
pub use filing::{Apart, Distinct};
pub use gate::OUTPUTS_KEPT;
pub use goals::Share;
pub use heavy::Exclusive;
pub use service::Session;
pub use session::{Caller, DB_ENV, conversation};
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
        checkout, daemon, decided, declared, goal, health, heavy, idle, issue, kit, line, notice, outbox, owner_chat,
        settings, stack, tmp, tracker, watch, worker,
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
        .aggregate::<declared::Gates>()
        .command::<declared::RecordGate>()
        .aggregate::<goal::GoalList>()
        .command::<goal::AddGoal>()
        .command::<goal::EditGoal>()
        .command::<goal::PutIssues>()
        .command::<goal::TakeIssues>()
        .command::<goal::DropGoal>()
        .aggregate::<line::Lines>()
        .command::<line::RecordLanding>()
        .command::<line::Promote>()
        .command::<line::ClearRed>()
        .command::<line::NoteGateEnded>()
        .command::<line::RefusePush>()
        .command::<line::RecordCut>()
        .command::<line::LeaveCut>()
        .command::<line::HoldLandings>()
        .command::<line::HoldCuts>()
        .command::<line::AwaitMutants>()
        .command::<line::FileMissed>()
        .command::<line::RecordListing>()
        .command::<line::RecordMerge>()
        .aggregate::<stack::Stacks>()
        .command::<stack::StackLanding>()
        .command::<stack::GreenLayer>()
        .command::<stack::RedLayer>()
        .command::<stack::EndedLayer>()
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
        .aggregate::<tmp::TmpLeftovers>()
        .command::<tmp::RecordLeft>()
        .aggregate::<heavy::Heavy>()
        .command::<heavy::EnqueueHeavy>()
        .command::<heavy::StartHeavy>()
        .command::<heavy::EndHeavy>()
        .command::<heavy::NoteRun>()
        .command::<heavy::NoteRules>()
        .command::<heavy::NoteHalt>()
        .command::<heavy::NoteDown>()
        .command::<heavy::NoteSwapDrain>()
        .aggregate::<daemon::Daemons>()
        .command::<daemon::StartDaemon>()
        .command::<daemon::NoteTick>()
        .command::<daemon::NoteRollback>()
        .command::<daemon::NoteSwap>()
        .command::<daemon::NoteSwapHeld>()
        .command::<daemon::NoteUpgrade>()
        .command::<daemon::NoteGlobalSync>()
        .command::<daemon::NoteGateLacks>()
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
        .command::<notice::QueueBriefing>()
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
    /// Its binary, and its swap to another ([`swap`]).
    swap: swap::Swapping,
    /// What runs beside the ticks, each item as the kind of work it is ([`beside`]).
    beside: Vec<beside::Work>,
    /// Orphans left by the last completed pass, for the watch's look.
    kept: Option<Vec<factorium_domain::watch::Found>>,
    /// The work dirs this process made that a job asked for since the last sweep
    /// ([`workdir`]): the sweep leaves them.
    work_dirs: std::collections::BTreeSet<PathBuf>,
    /// The work dirs made for a line move that nothing ran in since, by cache slot ([`workdir`]).
    untouched: std::collections::BTreeMap<PathBuf, workdir::Untouched>,
    /// The cache each work dir this app made or adopted goes back to ([`workdir`]).
    caches: workdir::Caches,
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
    /// How many times each was tried again as an install had a program missing, and on what
    /// ([`App::tries_again`]).
    tried_again: std::collections::BTreeMap<String, (String, u32)>,
    /// When each checkout's fetch was collected (ms), and the error that refuses tip reads
    /// until its next successful fetch.
    last_fetch: std::collections::BTreeMap<String, (i64, Option<String>)>,
    /// When each checkout's version left to another host was last asked of Homebrew (ms).
    left_at: std::collections::BTreeMap<String, i64>,
    /// The listeners for the owner's answers on Feishu, by the event each hears ([`answers`]).
    listeners: std::collections::BTreeMap<&'static str, answers::Listener>,
    /// When the owner's chat was last listed for messages no listener heard (ms).
    listed_at: Option<i64>,
    /// Each worker's process's CPU time as last read, and since when it held it
    /// ([`factorium_domain::health::Stills`]).
    stills: factorium_domain::health::Stills,
    /// The daemon's unreaped children at the last process scan, for the watch's look.
    zombies: usize,
    /// What the host checks before starting workers and gates, including the global sync retry.
    needs: needs::Checks,
    /// When this process last had the engine accounts read (ms): none yet, so a round is due as it starts ([`accounts`]).
    accounts_read_at: Option<i64>,
    /// Last observed `(wall, awake, monotonic)` clocks for OS sleep detection.
    last_clocks: Option<(i64, i64, i64)>,
    /// OS sleep gaps observed by this process: `(start_wall, end_wall, slept_ms)`.
    sleep_gaps: Vec<(i64, i64, i64)>,
    /// Host-sleep episode transition detected during the current tick before `NoteTick` commits it.
    sleep_in_tick: Option<Option<factorium_domain::daemon::HostSleep>>,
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

/// A clone runs on the same engine and sees the same work beside the ticks.
#[derive(Clone)]
pub struct App {
    engine: Arc<Engine<SqliteStore>>,
    before_submit: Option<Arc<dyn Fn() + Send + Sync>>,
    /// The host's clock, the app's one: events, waits, idle work's limit, commits.
    clock: Arc<dyn factorium_host::Clock>,
    host: Arc<dyn Host>,
    /// The database it was opened on. Its directory holds the rest: briefs,
    /// worktrees of the lines, the watch's home, evidence.
    db: PathBuf,
    by: By,
    /// The agent conversation its commands run in, which the owner's comments keep.
    conversation: Option<Conversation>,
    memory: Arc<std::sync::Mutex<Memory>>,
    merge_checks: Arc<line::MergeChecks>,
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
            engine: Arc::new(engine),
            before_submit: None,
            clock: host.clock(),
            host,
            db,
            by: By::Principal(by.into()),
            conversation: None,
            memory: Default::default(),
            merge_checks: Default::default(),
            proofs: Default::default(),
            rules: factorium_domain::heavy::RULES.into(),
        })
    }

    /// The same app, its commands run in the agent conversation `conversation`.
    pub fn in_conversation(mut self, conversation: Option<Conversation>) -> App {
        self.conversation = conversation;
        self
    }

    /// An app of its own over this one's store and host, its commands
    /// recorded as this one's: for work beside the ticks that writes.
    fn alike(&self) -> Answer<App> {
        let By::Principal(by) = &self.by else { unreachable!("an app is opened by a principal") };
        let app = App::open(&self.db, by, self.host.clone())?.in_conversation(self.conversation.clone());
        Ok(App { rules: self.rules.clone(), ..app })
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

    fn awake(&self) -> i64 {
        self.clock.awake()
    }

    fn monotonic(&self) -> i64 {
        self.clock.monotonic()
    }

    /// OS sleep ms observed by this process that fell between `from_wall` and now.
    pub(crate) fn slept_since(&self, from_wall: i64) -> i64 {
        self.memory
            .lock()
            .unwrap()
            .sleep_gaps
            .iter()
            .filter(|&&(_, end_w, _)| end_w > from_wall)
            .map(|&(start_w, end_w, slept)| if start_w >= from_wall { slept } else { slept.min(end_w - from_wall) })
            .sum()
    }

    /// Runs just before each command reaches the engine, so a scenario can
    /// interleave another writer between this app's read and its decision.
    pub fn on_submit(&mut self, run: impl Fn() + Send + Sync + 'static) {
        self.before_submit = Some(Arc::new(run));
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
        self.state::<HostSettings>(settings_id()).await
    }

    pub(crate) fn backend_of(&self, recorded: Option<&str>) -> factorium_host::Backend<'_> {
        self.host.backend(factorium_host::opened_on(recorded))
    }

    async fn checkout(&self, name: &str) -> Answer<Checkout> {
        let c = self.checkout_state(name).await?;
        if c.listed { Ok(c) } else { Err(Refusal::new("no_checkout", format!("{name} is not on the list"))) }
    }

    pub(crate) async fn checkout_state(&self, name: &str) -> Answer<Checkout> {
        self.state::<Checkouts>(checkout_id(name)).await
    }

    /// The fits configured at the repo's root at `rev`, and whether the gate
    /// `declared` there runs each ([`declared::Gate::fits`]); none where `rev` does not read.
    fn fits(&self, git: &Git, rev: &str, declared: &Declared) -> Vec<declared::Fitted> {
        let Ok((tree, id)) = git.sha(rev).and_then(|id| Ok((git.files(&id)?, id))) else { return Vec::new() };
        declared.gate.fits(&tree, |files| git.texts(&id, files))
    }

    fn data(&self) -> Data {
        Data::of(&self.db)
    }
}
