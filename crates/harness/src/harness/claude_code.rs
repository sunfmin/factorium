//! Claude Code, as a harness. It loads a directory's rules, skills and hooks
//! from the directory it starts in, so a start adds only the rest: the
//! directories beside it, the settings it may load, and the hooks that ask
//! the guard and report its status. The host user's skills and rules are one
//! more directory, kept by the host and holding nothing else of the user's,
//! so leaving their settings out still leaves out their hooks.

use serde::{Deserialize, Deserializer};

use super::session::{self, json_lines};
use super::store::Layout;
use super::{Dialog, Kind, Link, Login, Stop, Wall};
use crate::ask::{Asked, Headless};
use crate::chat::{Asking, Chat, Ending, Given, SessionTurn, Turns};
use crate::harness::{Call, Harness};
use crate::line::Line;
use crate::start::{Home, Start};
use crate::turn::{Marker, Note, Turn};

/// The field holding an account's token, which `claude setup-token` made:
/// also the variable a session is given it in.
const TOKEN: &str = "CLAUDE_CODE_OAUTH_TOKEN";

/// The setting that answers the warning Claude Code opens with when it is
/// started to work with nobody at its terminal: a session has nobody to accept
/// it, and stops there. On a host whose user accepted it once, their settings
/// say the same. Written as a member of a JSON object.
macro_rules! warning_accepted {
    () => {
        "\"skipDangerousModePermissionPrompt\":true"
    };
}
/// The setting that keeps Claude Code from asking, mid-session, to "Teach auto
/// mode about your environment?": it opens that dialog only while its
/// `auto-mode-setup` skill is not off (read in Claude Code 2.1.326). Written
/// as a member of a JSON object.
macro_rules! auto_mode_setup_off {
    () => {
        "\"skillOverrides\":{\"auto-mode-setup\":\"off\"}"
    };
}
/// The dialogs Claude Code opens on its own once a turn ended, which eat a
/// line typed at it (seen 2026-11-18 on two workers, whose landing's red
/// never reached them): each dismissed by Escape.
const ASKS_MIDWAY: &[Dialog] =
    &[Dialog { asks: "Teach auto mode about your environment?", keys: "Esc to cancel", dismiss: "\x1b" }];
/// Claude Code's usage-limit dialog (seen on eight workers 2026-12-06),
/// which it opens once its account's limit is met: both these lines, each an
/// option row of its own (`❯ 1. Stop and wait for limit to reset`), make it;
/// a screen that only quotes them in prose does not. One of its options
/// spends money: nothing ever answers it.
const LIMIT_LINES: [&str; 2] = ["Stop and wait for limit to reset", "Switch to usage credits"];
/// The dialog's option that names its reset: `… continue automatically at
/// Dec 8 at 6am`, on the host's clock.
const LIMIT_RESET: &str = "continue automatically at ";
/// Claude Code draws the pause in its transcript and again below the prompt.
const LIMIT_REACHED: &str = "∷ Usage limit reached";
const LIMIT_GONE: &str = "∷ Usage limit reset";
const LIMIT_FOOTER: &str = "⚠ Usage limit reached · limit resets ";
const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];

/// The time `text` opens with, as Claude Code names one: `Dec 8 at 6am`,
/// `6:30pm`, `18:00`.
fn wall(text: &str) -> Option<Wall> {
    let mut words = text.split(' ').map(|w| w.trim_end_matches([',', '.', ')']).to_lowercase()).peekable();
    let month = words.peek().and_then(|w| MONTHS.iter().position(|m| w.len() >= 3 && w.starts_with(m)));
    let date = match month {
        Some(m) => {
            words.next();
            let day: u8 = words.next()?.parse().ok().filter(|d| (1..=31).contains(d))?;
            words.next_if(|w| w == "at");
            Some((m as u8 + 1, day))
        }
        None => None,
    };
    let mut time = words.next()?;
    if let Some(half) = words.next_if(|w| w == "am" || w == "pm") {
        time.push_str(&half);
    }
    Some(Wall { date, minute: minute_of(&time)? })
}

/// The last status row decides, even while the footer is still on screen.
/// Use the footer alone if the status scrolled away. Only the engine's own
/// rows count, with the clock following their words even across a wrap.
fn paused(screen: &[String]) -> Option<Stop> {
    let mut footer = None;
    for (at, line) in screen.iter().enumerate().rev() {
        let said = line.trim();
        if !said.starts_with(['∷', '⚠']) {
            continue;
        }
        let row = screen[at..].iter().flat_map(|l| l.split_whitespace()).collect::<Vec<_>>().join(" ");
        if row.starts_with(LIMIT_GONE) {
            return None;
        }
        let pause = |until| Stop::Paused { said: said.into(), until };
        if let Some(rest) = row.strip_prefix(LIMIT_REACHED) {
            let rest = rest.strip_prefix(" again").unwrap_or(rest);
            let clock = rest.strip_prefix(" · set to ").and_then(|s| s.strip_prefix(LIMIT_RESET));
            return clock.and_then(wall).map(pause).or(footer);
        }
        footer = footer.or_else(|| row.strip_prefix(LIMIT_FOOTER).and_then(wall).map(pause));
    }
    footer
}

/// The row of `screen` that is Claude Code's numbered option `words`, as its
/// dialog draws one: after its cursor glyph, if any, its number, then its words.
fn option<'a>(screen: &'a [String], words: &str) -> Option<&'a str> {
    screen.iter().map(|l| l.trim()).find(|l| {
        let rest = l.trim_start_matches(|c: char| c.is_whitespace() || !c.is_ascii());
        let unnumbered = rest.trim_start_matches(|c: char| c.is_ascii_digit());
        unnumbered.len() < rest.len() && unnumbered.strip_prefix(". ").is_some_and(|w| w.starts_with(words))
    })
}

/// `6am`, `6:30pm` or `18:00` as the minute of the day.
fn minute_of(time: &str) -> Option<u32> {
    let (clock, half) = match time.strip_suffix("am").or_else(|| time.strip_suffix("pm")) {
        Some(clock) => (clock, Some(time.ends_with("pm"))),
        None => (time, None),
    };
    let (h, m) = clock.split_once(':').map_or((clock, "0"), |(h, m)| (h, m));
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    let h = match half {
        Some(pm) if (1..=12).contains(&h) => h % 12 + if pm { 12 } else { 0 },
        None if h < 24 && clock.contains(':') => h,
        _ => return None,
    };
    (m < 60).then_some(h * 60 + m)
}

/// Turns off Claude Code's prompt suggestions: the grey ghost text it puts in
/// the prompt box once a turn ends. A session, an interactive session and the asking session
/// have nobody at that prompt, and whoever reads their screen could take the
/// suggestion for a person's word. The variable wins
/// over every settings file, and is set in the launch, so the host user's own
/// settings are left as they are.
const NO_SUGGESTIONS: &str = "CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION=false";

/// Claude Code's flag for a directory added to the one it was started in.
const ADD_DIR: &str = "--add-dir";
/// Claude Code's flag for which settings it loads.
const SETTING_SOURCES: &str = "--setting-sources";
/// Claude Code's flag for the model of the session.
const MODEL: &str = "--model";
/// Claude Code's flag for settings added to those it loads.
const SETTINGS: &str = "--settings";

/// The settings a session loads: those of the directory it starts in, and
/// nothing of the host user's: no hook, no MCP server, no permission.
const SOURCES: &str = "project";

/// The event of Claude Code before each tool call: where the guard is asked.
const BEFORE_A_CALL: &str = "PreToolUse";
/// The events of Claude Code at which a session's state changes: what the
/// session backend hears of, to report it (`REPORT`). With the user's
/// settings left out, nothing else tells it.
const STATE_EVENTS: [&str; 12] = [
    "SessionStart",
    "UserPromptSubmit",
    "PostToolUse",
    "PostToolUseFailure",
    ASKS_PERMISSION,
    "SubagentStart",
    "SubagentStop",
    "TeammateIdle",
    "PostCompact",
    "Stop",
    "StopFailure",
    "SessionEnd",
];
/// The one of them at which Claude Code is about to ask for permission. It
/// does so even with its permission prompts skipped, for a shell command it
/// cannot read, a child session's too (2.1.358).
const ASKS_PERMISSION: &str = "PermissionRequest";
/// The hook that refuses whatever Claude Code would ask permission for: a
/// session has nobody at its terminal to answer, and stood there for good.
/// The refused call reads `message` as its result, and the turn goes on.
/// Never an approval: what it asks of may be a removal.
const REFUSE: &str = "cat >/dev/null; printf '%s' '{\"hookSpecificOutput\":{\"hookEventName\":\"PermissionRequest\",\
     \"decision\":{\"behavior\":\"deny\",\"message\":\"Refused, not run: Claude Code asked for permission, and nobody \
     is at this terminal to give it. Do not send the same call again. Write a shell command plainer: one simple command \
     a call, no zsh-only expansion, each path a removal takes written out. Settle a question yourself.\"}}}'";
/// How long Claude Code waits on one report, in seconds: a session backend
/// that does not answer holds no tool call up.
const REPORT_TIMEOUT: u64 = 10;
/// Has Claude Code load the rules of the directories added to it: the repo's
/// own, in the worktree, and the added rules, in the added directory's copy. Their hooks
/// are not loaded: what a repo must enforce belongs in its gate.
const ADDED_RULES: &str = "CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD";
/// Keeps Claude Code from carrying what one session learned to the next on
/// this host: a start directory is what its repo says, the same on every host.
const NO_MEMORY: &str = "CLAUDE_CODE_DISABLE_AUTO_MEMORY";
/// The variables a session's environment sets for Claude Code.
const ENVIRONMENT: [&str; 3] = [ADDED_RULES, NO_MEMORY, "CLAUDE_CODE_SANDBOXED"];

/// What a host keeps for Claude Code: the host user's skills and rules, as
/// a directory added to a session's holds them, and nothing else. Claude Code
/// loads the skills and the rules of an added directory, and not its
/// settings; a skill of the start directory's wins over one of the same name there.
const KEPT_LINKS: &[Link] = &[];

/// The shell line that tells orca of a session's state: the hook orca installs
/// on its host for Claude Code, which reads the event on standard input and
/// knows its terminal from the environment orca gave it. orca puts the same
/// line in the user's settings, which a session in its start directory does not load. On
/// a host where orca installed none, nothing is told.
const REPORT: &str = "hook=\"${HOME-}/.orca/agent-hooks/claude-hook.sh\"; if [ -x \"$hook\" ]; \
     then ORCA_HOOK_AGENT_PID=\"$PPID\" /bin/sh \"$hook\"; else cat >/dev/null; fi";

/// `text` as a JSON string, quotes and all.
fn json_text(text: &str) -> String {
    serde_json::Value::from(text).to_string()
}

/// The settings added to a session's: the guard, a hook Claude Code runs
/// before every tool call with the line `guard`, the report, a hook it
/// runs with the line `report` wherever the session's state changes, the
/// refusal of what it would ask permission for (`REFUSE`), the
/// answer to the warning it would stop at, whatever command starts it, and
/// its auto-mode setup off, which would open a dialog mid-session. They
/// are added to the start directory's own hooks, which run beside them.
fn added_settings(guard: &str, report: &str) -> String {
    let guard = format!("{{\"type\":\"command\",\"command\":{}}}", json_text(guard));
    let report = format!("{{\"type\":\"command\",\"command\":{},\"timeout\":{REPORT_TIMEOUT}}}", json_text(report));
    let refuse = format!("{{\"type\":\"command\",\"command\":{}}},", json_text(REFUSE));
    let mut settings = format!("{{\"hooks\":{{\"{BEFORE_A_CALL}\":[{{\"hooks\":[{guard},{report}]}}]");
    for event in STATE_EVENTS {
        let first = if event == ASKS_PERMISSION { refuse.as_str() } else { "" };
        settings.push_str(&format!(",\"{event}\":[{{\"hooks\":[{first}{report}]}}]"));
    }
    settings.push_str(concat!("},", warning_accepted!(), ",", auto_mode_setup_off!()));
    settings.push('}');
    settings
}

/// The turn a session file's `text` records: of the lines run in `cwd`, or
/// of all of them when the file is `own` the session's (its initial brief
/// pointer names it, Claude Code started in a start directory; or its id
/// does). `None`: none of it is the session's, or it holds no turn. A
/// sidechain is a child session; a turn its user interrupted ended there
/// (Claude Code 2.1.332 writes a user line naming the message it stopped,
/// `interruptedMessageId`, and no end).
fn recorded_turn(cwd: &str, text: &str, own: bool) -> Option<Turn> {
    // Each line is read once, into only what a turn needs: a long session
    // is tens of megabytes of tool output nobody looks at here.
    let mut entries: Vec<Entry> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Ok(entry) = serde_json::from_str(line) {
            entries.push(entry);
        }
    }
    let here = entries
        .iter()
        .any(|entry| !entry.sidechain() && entry.cwd().is_some_and(|recorded| session::same_cwd(recorded, cwd)));
    if !here && !own {
        return None;
    }
    let notes: Vec<Note> = entries.iter().filter_map(|entry| note(cwd, entry, own)).collect();
    crate::turn::latest(&notes)
}

/// What a turn reads of one session line. Every other field is skipped
/// unparsed; a field of another shape reads as absent, as a JSON value's
/// lookup would, but a `message` that is no object leaves the line unread.
#[derive(Deserialize)]
struct Entry {
    #[serde(rename = "isSidechain", default)]
    sidechain: Option<serde_json::Value>,
    #[serde(default)]
    cwd: Option<serde_json::Value>,
    #[serde(default)]
    timestamp: Option<serde_json::Value>,
    #[serde(rename = "type", default)]
    kind: Option<serde_json::Value>,
    #[serde(rename = "isCompactSummary", default)]
    compact: Option<serde_json::Value>,
    #[serde(rename = "interruptedMessageId", default)]
    interrupted: Option<serde_json::Value>,
    #[serde(default)]
    message: Option<Message>,
}

/// What a turn reads of a line's message.
#[derive(Deserialize)]
struct Message {
    #[serde(default)]
    stop_reason: Option<serde_json::Value>,
}

impl Entry {
    fn sidechain(&self) -> bool {
        self.sidechain == Some(serde_json::Value::Bool(true))
    }

    fn cwd(&self) -> Option<&str> {
        self.cwd.as_ref()?.as_str()
    }
}

/// The first primary user message must be this session's brief pointer.
/// Tool results, queued input, replies and later mentions cannot associate
/// another session's session. The pointer match is shared with Codex.
fn names_brief(text: &str, brief: &str) -> bool {
    for value in json_lines(text) {
        if value["isSidechain"] == true {
            continue;
        }
        match value["type"].as_str() {
            Some("user") => return session::brief_match(&value, brief).unwrap_or(false),
            Some("assistant") => return false,
            _ => {}
        }
    }
    false
}

fn note(cwd: &str, entry: &Entry, named: bool) -> Option<Note> {
    if !named && entry.cwd().is_some_and(|recorded| !session::same_cwd(recorded, cwd)) {
        return None;
    }
    let child = entry.sidechain();
    let at = session::parse_iso(entry.timestamp.as_ref()?.as_str()?)?;
    match entry.kind.as_ref()?.as_str()? {
        // A compaction's summary is written as the user's, but nobody asked
        // anything: compacted while idle, the session stays at its prompt.
        "user" if entry.compact == Some(serde_json::Value::Bool(true)) => None,
        "user" if entry.interrupted.is_some() => Some(Note { marker: Marker::End, at, child }),
        "user" => Some(Note { marker: Marker::Start, at, child }),
        "assistant" if entry.message.as_ref()?.stop_reason.as_ref()?.as_str() == Some("end_turn") => {
            Some(Note { marker: Marker::End, at, child })
        }
        _ => None,
    }
}

/// The text the session line `v` says the session took from its user: a
/// prompt of its own (a tool's result is a `user` line too, but its content
/// is no string), or text typed during a turn, held, and read by it as a
/// `queued_command` attachment (Claude Code 2.1.330).
fn taken(v: &serde_json::Value) -> Option<&str> {
    match v["type"].as_str()? {
        "user" => v["message"]["content"].as_str(),
        "attachment" if v["attachment"]["type"] == "queued_command" => v["attachment"]["prompt"].as_str(),
        _ => None,
    }
    .map(unpasted)
}

/// Text as it was typed, out of the block Claude Code writes a long paste
/// in: `<pasted_content id="…">`, the text, `</pasted_content id="…">`
/// (2.1.3xx; rollmind#58's and #69's workers took word that their role
/// changed so on 2026-11-23, factorium#281).
fn unpasted(text: &str) -> &str {
    let text = text.trim();
    let Some((id, body)) = text.strip_prefix("<pasted_content id=\"").and_then(|rest| rest.split_once("\">")) else {
        return text;
    };
    body.strip_suffix(&format!("</pasted_content id=\"{id}\">")).map_or(text, str::trim)
}

/// Claude Code asked one question headless (`claude -p`, read in Claude Code
/// 2.1.329): no tools, no settings of any source (and so no CLAUDE.md
/// either), no MCP servers, its answer one JSON object.
const HEADLESS: Headless = Headless {
    flags: "-p --tools '' --setting-sources '' --strict-mcp-config --output-format json",
    model: MODEL,
    again: Some("--resume"),
    files: crate::ask::no_files,
    read: asked,
    stand_in: asked_stand_in,
};

/// What `claude -p --output-format json` printed: its answer in `result`,
/// unless `is_error`; the tokens of each model it used in `modelUsage`.
fn asked(out: &str, _model: Option<&str>) -> Result<Asked, String> {
    let said: serde_json::Value =
        serde_json::from_str(out.trim()).map_err(|e| format!("claude-code answered no JSON ({e}): {out}"))?;
    let text = said["result"].as_str().unwrap_or_default().to_string();
    if said["is_error"].as_bool() != Some(false) {
        return Err(format!("claude-code answered an error: {}", if text.is_empty() { out.trim() } else { &text }));
    }
    let session = said["session_id"].as_str().filter(|s| !s.is_empty()).ok_or("claude-code named no session_id")?;
    let models = said["modelUsage"].as_object().cloned().unwrap_or_default();
    let sum = |field: &str| models.values().map(|m| m[field].as_u64().unwrap_or(0)).sum::<u64>();
    let tokens_in = sum("inputTokens") + sum("cacheReadInputTokens") + sum("cacheCreationInputTokens");
    let model = models.keys().cloned().collect::<Vec<_>>().join("+");
    Ok(Asked { session: session.into(), model, text, tokens_in, tokens_out: sum("outputTokens") })
}

fn asked_stand_in(a: &Asked) -> String {
    let usage = serde_json::json!({ "inputTokens": a.tokens_in, "outputTokens": a.tokens_out });
    let said = serde_json::json!({ "type": "result", "is_error": false, "session_id": a.session, "result": a.text, "modelUsage": { a.model.clone(): usage } });
    said.to_string()
}

/// Claude Code, as a harness: what its module says of it.
pub(super) struct ClaudeCode;

impl Kind for ClaudeCode {
    const KEY: &'static str = "claude-code";
    const LOGIN: Login = Login::Token(TOKEN);
    /// The harness directory under a user's home.
    const USER_HOME: Option<&'static str> = Some(".claude");
    const KEPT_LINKS: &'static [Link] = KEPT_LINKS;
    /// No permission prompts.
    const PROGRAM: &'static str = "claude";
    const STOCK_ARGUMENTS: &'static str = "--dangerously-skip-permissions";
    const ASKS_FIRST: Option<&'static str> = None;
    const SHOWS_UP: Option<&'static str> = None;
    const ASKS_MIDWAY: &'static [Dialog] = ASKS_MIDWAY;
    const ENVIRONMENT: &'static [&'static str] = &ENVIRONMENT;
    const CONVERSATION: Option<&'static str> = Some("CLAUDE_CODE_SESSION_ID");
    /// The exit code that tells Claude Code a hook refuses the call.
    const REFUSED: u8 = 2;
    /// Escape. Text queued behind the turn is then submitted as the next turn.
    const INTERRUPT: &'static str = "\x1b";
    const HEADLESS: Option<Headless> = Some(HEADLESS);

    fn kept(_start: &Start) -> Result<Vec<(&'static str, String)>, String> {
        Ok(Vec::new())
    }

    const TOLD_IN: Option<&'static str> = None;

    fn guards(_home: &std::path::Path) -> Option<Vec<String>> {
        None
    }

    fn start_dir<'a>(start: &Start<'a>) -> &'a str {
        start.dir
    }

    /// Beyond the switches `ENVIRONMENT` names: its prompt suggestions off.
    /// Its home is the host user's own (`Harness::home`), so nothing points
    /// it elsewhere.
    fn environment(line: Line, _start: &Start) -> Line {
        line.arg(NO_SUGGESTIONS)
    }

    /// What Claude Code is given to put a session in its start directory:
    /// the worktree and the added directory's copy added; the user's
    /// settings left out, the guard and the report added, and the caller's
    /// model.
    fn added(line: Line, start: &Start) -> Line {
        let settings = added_settings(&start.hook(Harness::ClaudeCode), REPORT);
        let line = line.flag(ADD_DIR, start.worktree).flag(ADD_DIR, start.dir);
        line.arg(SETTING_SOURCES).arg(SOURCES).flag(SETTINGS, &settings).flag_if(MODEL, start.model)
    }

    /// The brief pointer as the session's first prompt. `--` ends its flags
    /// first: `--add-dir` takes every word after it, so a prompt after it
    /// alone would be read as a directory.
    fn briefed(line: String, brief: &str) -> (String, Option<String>) {
        (Line::new().launch(&line).fixed(" -- ").word(&crate::brief::brief_pointer(brief)).done(), None)
    }

    fn call<'de, D: Deserializer<'de>>(described: D) -> Result<Call, D::Error> {
        super::tool_call(described, "Bash")
    }

    /// Its usage-limit dialog, both its option rows ([`option`]): its account
    /// used up, the dialog's first row its words, until the reset it names,
    /// if it names one. Else its usage-limit line ([`paused`]).
    fn stopped(screen: &[String]) -> Option<Stop> {
        let (Some(row), Some(_)) = (option(screen, LIMIT_LINES[0]), option(screen, LIMIT_LINES[1])) else {
            return paused(screen);
        };
        let flat = screen.join(" ").split_whitespace().collect::<Vec<_>>().join(" ");
        Some(Stop::Quota(row.into(), flat.split(LIMIT_RESET).nth(1).and_then(wall)))
    }

    /// Sessions are filed under the directory Claude Code starts in, the
    /// session's start directory, and only there: each file beneath it (a
    /// child session's too) says its worktree. The rest of `projects`, every
    /// other directory's sessions on the host, is never read.
    fn layout(start: &str, _cwd: &str) -> Layout {
        Layout::Tree { dir: format!("{PROJECTS}/{}", project_name(start)), extension: "jsonl" }
    }

    fn could_record(cwd: &str, text: &str, brief: &str) -> bool {
        session::names_cwd_or_brief(cwd, text, brief)
    }

    fn recorded_turn(cwd: &str, text: &str, brief: &str) -> Option<Turn> {
        recorded_turn(cwd, text, names_brief(text, brief))
    }

    /// The session a stand-in writes for this turn: its brief pointer, then,
    /// unless `open`, its end.
    fn stand_in(cwd: &str, brief: &str, open: bool, at: u64) -> String {
        stand_in_lines(cwd, Some(&crate::brief::brief_pointer(brief)), (!open).then_some("done"), true, at)
    }

    const SPENT: Option<super::ReadSpent> = Some(spent);

    /// As [`took`] reads it.
    fn prompted(_handed: &super::Handed, text: &str, said: &str, since: u64) -> Option<bool> {
        Some(took(text, said, since))
    }

    fn took(cwd: &str, said: &str, at: u64) -> Option<String> {
        Some(stand_in_lines(cwd, Some(said), Some("done"), true, at))
    }
}

/// The tokens a session file spent: each assistant message's `usage` once,
/// by its id (it writes a line per part of a message, each with the
/// message's usage), its cached input counted as input.
fn spent(text: &str) -> (u64, u64) {
    tokens(json_lines(text))
}

/// The tokens the session lines `lines` spent, as [`spent`] counts them.
fn tokens(lines: impl Iterator<Item = serde_json::Value>) -> (u64, u64) {
    let mut by_id = std::collections::BTreeMap::new();
    for (line, value) in lines.enumerate() {
        let message = &value["message"];
        let usage = &message["usage"];
        if value["type"] != "assistant" || !usage.is_object() {
            continue;
        }
        let n = |field: &str| usage[field].as_u64().unwrap_or(0);
        let given = n("input_tokens") + n("cache_creation_input_tokens") + n("cache_read_input_tokens");
        let id = message["id"].as_str().map_or_else(|| line.to_string(), str::to_string);
        by_id.insert(id, (given, n("output_tokens")));
    }
    by_id.values().fold((0, 0), |(i, o), (gi, go)| (i + gi, o + go))
}

/// What only Claude Code does: run a chat session (`crate::chat`), and read
/// a session by its id.
impl Harness {
    /// The line a terminal runs for the chat session `chat`; `None`: it runs none.
    pub fn chat_line(self, chat: &Chat) -> Option<String> {
        (self == Harness::ClaudeCode).then(|| chat_line(chat))
    }

    /// The turn session `id`, its file under `home`, is in. `None`: its file
    /// is not there, or records no turn.
    pub(super) fn named_turn(self, home: &Home, id: &str) -> Option<Turn> {
        recorded_turn("", &self.named_text(home, id)?, true)
    }

    /// Whether session `id`, its file under `home`, took `said` from its
    /// user at or after `since` (epoch seconds). `None`: its file is not there.
    pub(super) fn named_prompted(self, home: &Home, id: &str, said: &str, since: u64) -> Option<bool> {
        self.named_text(home, id).map(|text| took(&text, said, since))
    }

    /// The turn chat session `session`, its files under `home`, took the
    /// owner chat's prompt `given` in, as far as it went. `None`: its file is
    /// not there, or it did not take it.
    pub fn chat_given(self, home: &Home, session: &str, given: Given) -> Option<SessionTurn> {
        let turns = turns(&self.named_text(home, session)?, &[given], false);
        turns.turns.into_iter().find(|t| t.by_chat)
    }

    /// A stand-in chat session `session` run in `cwd` takes `said`, if any,
    /// at `at` (epoch seconds), and says `answer`, if any, its turn ended if
    /// `ended`: the lines its file under `home` gains.
    pub fn chat_stand_in(
        self,
        home: &Home,
        (cwd, session): (&str, &str),
        said: Option<&str>,
        answer: Option<&str>,
        ended: bool,
        at: u64,
    ) -> std::io::Result<()> {
        use std::io::Write;
        let file = stand_in_file(home.path(), cwd, session);
        std::fs::create_dir_all(file.parent().expect("a parent"))?;
        let mut f = std::fs::File::options().create(true).append(true).open(file)?;
        f.write_all(stand_in_lines(cwd, said, answer, ended, at).as_bytes())
    }

    /// The files of the sessions run in `cwd`, their files under `home`,
    /// each holding one session's main lines (a subagent's are its own).
    pub fn session_files(self, home: &Home, cwd: &str) -> Vec<std::path::PathBuf> {
        if self != Harness::ClaudeCode {
            return Vec::new();
        }
        let dir = project_dir(home.path(), cwd);
        let files = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path());
        let mut files: Vec<_> = files.filter(|f| f.extension().is_some_and(|e| e == "jsonl") && f.is_file()).collect();
        files.sort();
        files
    }

    /// The turns the piece `text` of a session's file holds, read from a
    /// line's start: `given` the prompts the owner chat gave its terminal,
    /// `running_by_chat` whether it typed the turn running where the piece
    /// starts. `None`: it keeps no file to read.
    pub fn turns(self, text: &str, given: &[Given], running_by_chat: bool) -> Option<Turns> {
        (self == Harness::ClaudeCode).then(|| turns(text, given, running_by_chat))
    }

    /// The text of session `id`'s file under `home`. `None`: it is not
    /// there, or this harness files no session by its id.
    fn named_text(self, home: &Home, id: &str) -> Option<String> {
        (self == Harness::ClaudeCode).then(|| session_text(home.path(), id)).flatten()
    }
}

/// Claude Code's flag that resumes the session it names, keeping its id.
const RESUME: &str = "--resume";
/// Claude Code's flag that starts a fresh session under the id it names.
const SESSION_ID: &str = "--session-id";

/// The line a terminal runs for a chat session, as `chat` says: in its
/// directory, every setting source its owner's sessions there load, the
/// launch command's permission mode, its session resumed or started under
/// its id, so its file is known before it writes one.
fn chat_line(chat: &crate::chat::Chat) -> String {
    let line = Line::new().fixed("cd ").word(chat.dir).fixed(" && export").set("PATH", chat.path).fixed(" && ");
    let line = line.launch(&super::command::<ClaudeCode>(chat.command)).flag_if(MODEL, chat.model);
    let line = line.flag(if chat.resume { RESUME } else { SESSION_ID }, chat.session).done();
    match chat.secrets {
        Some(file) => crate::line::secrets_first(file, &line),
        None => line,
    }
}

/// The file of session `id` under the home `root`: Claude Code files each
/// session as `projects/<its directory>/<id>.jsonl`.
fn session_file(root: &std::path::Path, id: &str) -> Option<std::path::PathBuf> {
    let name = format!("{id}.jsonl");
    let dirs = std::fs::read_dir(root.join(PROJECTS)).ok()?;
    dirs.flatten().map(|d| d.path().join(&name)).find(|f| f.is_file())
}

/// The text of session `id`'s file under the home `root`.
fn session_text(root: &std::path::Path, id: &str) -> Option<String> {
    std::fs::read_to_string(session_file(root, id)?).ok()
}

/// Whether a session line says its user stopped the turn.
fn interrupted(v: &serde_json::Value) -> bool {
    v["type"] == "user" && v.get("interruptedMessageId").is_some()
}

/// Whether the session file `text` took `said` from its user at or after
/// `since`. Text typed while a turn runs is written first as a
/// `queue-operation`, held, and is taken once a turn reads it: the running
/// turn, as a `queued_command` attachment of it, or the next, as its `user`
/// prompt.
fn took(text: &str, said: &str, since: u64) -> bool {
    json_lines(text).any(|v| takes(&v, &Given { text: said, since }))
}

/// Whether the session line `v` took the prompt `given`: its text, at or
/// after the time it was given from. The one rule of who typed a prompt.
fn takes(v: &serde_json::Value, given: &Given) -> bool {
    let at = v["timestamp"].as_str().and_then(session::parse_iso);
    taken(v).map(str::trim) == Some(given.text.trim()) && at.is_some_and(|at| at >= given.since)
}

/// Whether the session line `v` starts a turn: a prompt its user typed, not
/// the line saying they stopped a turn, a compaction's summary, or a line
/// Claude Code writes as theirs for its own (`isMeta`).
fn prompts(v: &serde_json::Value) -> bool {
    v["type"] == "user"
        && v["message"]["content"].is_string()
        && !interrupted(v)
        && v["isCompactSummary"] != true
        && v["isMeta"] != true
}

/// The turns the piece `text` of a session's file holds, read from a line's
/// start, `given` the prompts the owner chat gave its terminal, and
/// `running_by_chat` whether it typed the turn running there: the one
/// reader of a session's turns, for the owner chat and for tells alike. A
/// subagent's lines and a line not whole yet say nothing.
///
/// A turn starts at its prompt; one running when the piece starts has none.
/// The owner chat typed it if it took one of `given` (as [`takes`] reads
/// it), its prompt or a prompt queued into it. Claude Code writes one
/// message as several lines sharing its `id`, one per content block, each
/// carrying the message's `stop_reason`. A turn ends with all the lines of
/// its message whose `stop_reason` is `end_turn` (its final message): once
/// a line after them follows, or they hold its text. Its text is then that
/// message's alone (the earlier ones are the session at work); a turn its
/// user stops ends there, and one not ended yet says all it said so far.
/// The read stops before a final message whose text is not read yet, so the
/// next read takes it whole.
fn turns(text: &str, given: &[Given], running_by_chat: bool) -> Turns {
    let mut read = Turns::default();
    let mut on: Option<Reading> = None;
    let mut start = 0;
    for line in text.split_inclusive('\n').take_while(|l| l.ends_with('\n')) {
        let (from, v) = (start, serde_json::from_str::<serde_json::Value>(line.trim()).ok());
        start += line.len();
        let Some(v) = v.filter(|v| v["isSidechain"] != true) else { continue };
        let at = v["timestamp"].as_str().and_then(session::parse_iso).unwrap_or(0);
        let id = v["message"]["id"].as_str().map(str::to_string);
        let follows =
            |end: &Final| v["type"] == "user" || (v["type"] == "assistant" && (end.id.is_none() || id != end.id));
        if let Some(r) = on.take_if(|r| r.end.as_ref().is_some_and(follows)) {
            read.turns.push(r.ended());
        }
        if interrupted(&v) {
            read.turns.extend(on.take().map(Reading::stopped));
            continue;
        }
        let typed_by_chat = given.iter().any(|g| takes(&v, g));
        if prompts(&v) {
            read.turns.extend(on.take().map(|r| r.turn));
            let by_chat = typed_by_chat;
            let prompt = taken(&v).map(str::to_string);
            on =
                Some(Reading { turn: SessionTurn { prompt, by_chat, ..SessionTurn::default() }, ..Reading::default() });
            continue;
        }
        if v["type"] != "assistant" && !typed_by_chat {
            continue;
        }
        let r = on.get_or_insert_with(|| Reading::running(read.turns.last().map_or(running_by_chat, |t| t.by_chat)));
        r.turn.by_chat |= typed_by_chat;
        if v["type"] != "assistant" {
            continue;
        }
        let blocks = v["message"]["content"].as_array().into_iter().flatten();
        for b in blocks.filter(|b| b["type"] == "tool_use" && b["name"] == ASK) {
            let id = b["id"].as_str().unwrap_or_default().to_string();
            r.turn.asked.push(Asking { id, questions: questions(&b["input"]), at });
        }
        if r.end.is_none() && v["message"]["stop_reason"] == "end_turn" {
            r.end = Some(Final { from, line: r.lines.len(), id: id.clone(), at });
        }
        if let Some(end) = &mut r.end {
            end.at = at;
        }
        r.lines.push(v);
    }
    read.read = start;
    if let Some(r) = on {
        match &r.end {
            Some(end) if texts(&r.lines[end.line..]).is_empty() => {
                read.read = end.from;
                read.turns.push(r.running_turn());
            }
            Some(_) => read.turns.push(r.ended()),
            None => read.turns.push(r.running_turn()),
        }
    }
    read
}

/// A turn being read: what it says so far, its message lines, and its final
/// message once one began.
#[derive(Default)]
struct Reading {
    turn: SessionTurn,
    lines: Vec<serde_json::Value>,
    end: Option<Final>,
}

/// A turn's final message begun: the byte its first line starts at, that
/// line's place among the turn's lines, its id, and its last line's time.
struct Final {
    from: usize,
    line: usize,
    id: Option<String>,
    at: u64,
}

impl Reading {
    /// A turn with no prompt in the piece, running on from the one before:
    /// typed by the owner chat if that one was.
    fn running(by_chat: bool) -> Reading {
        Reading { turn: SessionTurn { by_chat, ..SessionTurn::default() }, ..Reading::default() }
    }

    fn counted(mut self, text: String, ended: Option<Ending>) -> SessionTurn {
        (self.turn.tokens_in, self.turn.tokens_out) = tokens(self.lines.into_iter());
        self.turn.text = text;
        self.turn.ended = ended;
        self.turn
    }

    /// It ended with its final message.
    fn ended(self) -> SessionTurn {
        let end = self.end.as_ref().expect("a final message");
        let (text, ended) =
            (texts(&self.lines[end.line..]), Ending::Final { id: end.id.clone().unwrap_or_default(), at: end.at });
        self.counted(text, Some(ended))
    }

    /// Its user stopped it.
    fn stopped(self) -> SessionTurn {
        let text = texts(&self.lines);
        self.counted(text, Some(Ending::Stopped))
    }

    /// It has not ended yet.
    fn running_turn(self) -> SessionTurn {
        let text = texts(&self.lines);
        self.counted(text, None)
    }
}

/// The text blocks of messages' `lines`, each a paragraph.
fn texts(lines: &[serde_json::Value]) -> String {
    let blocks = lines.iter().flat_map(|v| v["message"]["content"].as_array().into_iter().flatten());
    let texts = blocks.filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str());
    texts.collect::<Vec<_>>().join("\n\n")
}

/// The lines a stand-in session run in `cwd` writes at `at` for one turn:
/// its prompt `said`, if any, then, if it answered, `answer`, its turn ended
/// if `ended`.
fn stand_in_lines(cwd: &str, said: Option<&str>, answer: Option<&str>, ended: bool, at: u64) -> String {
    let iso = session::format_iso(at);
    let line = |kind: &str, message: serde_json::Value| {
        let line =
            serde_json::json!({ "type": kind, "timestamp": iso, "cwd": cwd, "isSidechain": false, "message": message });
        format!("{line}\n")
    };
    let mut lines = said.map(|s| line("user", serde_json::json!({ "role": "user", "content": s }))).unwrap_or_default();
    if let Some(answer) = answer {
        let usage = serde_json::json!({ "input_tokens": 3, "cache_creation_input_tokens": 5, "cache_read_input_tokens": 7, "output_tokens": 11 });
        let stop = if ended { "end_turn" } else { "tool_use" };
        let content = serde_json::json!([{ "type": "text", "text": answer }]);
        let message = serde_json::json!({ "id": format!("msg_{at}_{}", lines.len()), "role": "assistant", "stop_reason": stop, "usage": usage, "content": content });
        lines.push_str(&line("assistant", message));
    }
    lines
}

/// Where a stand-in chat session `id` run in `cwd` keeps its file under the home `root`.
fn stand_in_file(root: &std::path::Path, cwd: &str, id: &str) -> std::path::PathBuf {
    project_dir(root, cwd).join(format!("{id}.jsonl"))
}

/// Where the sessions run in `cwd` keep their files under the home `root`.
fn project_dir(root: &std::path::Path, cwd: &str) -> std::path::PathBuf {
    root.join(PROJECTS).join(project_name(cwd))
}

/// The directory under its home's [`PROJECTS`] where Claude Code keeps the
/// sessions started in `cwd`: named by `cwd`, each character but a letter
/// or a digit a `-`.
fn project_name(cwd: &str) -> String {
    cwd.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

/// Where under its home Claude Code keeps its sessions, a directory for each
/// directory one started in.
const PROJECTS: &str = "projects";

/// The tool a session asks its user with.
const ASK: &str = "AskUserQuestion";

/// The questions of an AskUserQuestion call's `input`.
fn questions(input: &serde_json::Value) -> Vec<crate::chat::Question> {
    let s = |v: &serde_json::Value| v.as_str().unwrap_or_default().to_string();
    let each = input["questions"].as_array().into_iter().flatten();
    each.map(|q| crate::chat::Question {
        header: s(&q["header"]),
        question: s(&q["question"]),
        options: q["options"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|o| (s(&o["label"]), s(&o["description"])))
            .collect(),
        multi: q["multiSelect"] == true,
    })
    .collect()
}
