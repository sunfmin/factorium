//! Codex, as a harness. It is started as an interactive session, never as
//! one run of a prompt. It cannot be told to leave the host user's
//! configuration out, so it gets a private user directory per session, and
//! everything it is told — hooks, trust, rules from outside its start
//! directory — goes on its start line. It finds skills in directories of its
//! own; it also always loads the host user's home skills, and of two skills
//! of one name it shows both, so a shadowed host skill is turned off.

use serde::Deserializer;
use serde_json::{Value, json};

use super::session::{self, json_lines};
use super::store::Layout;
use super::{Dialog, Kind, Link, Login, Stop};
use crate::ask::Asked;
use crate::harness::{Call, Harness};
use crate::line::Line;
use crate::start::RULES;
use crate::start::Start;
use crate::turn::{Marker, Note, Turn};

/// The screen with its whitespace collapsed, so wrapped words still match.
fn joined(output: &[String]) -> String {
    output.join(" ").split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Codex's task-refusal screen, seen 2026-10-26.
fn task_refusal(output: &[String]) -> Option<String> {
    let words = "We take extra care with some cybersecurity requests. If you're doing authorized security work, apply for Daybreak to get broader access.";
    joined(output).contains(words).then(|| words.to_string())
}

/// Codex's capacity words, seen 2026-10-26.
fn capacity_stop(output: &[String]) -> Option<String> {
    let words = "Selected model is at capacity. Please try a different model.";
    joined(output).contains(words).then(|| words.to_string())
}

/// Codex's usage-limit screen, an account quota: both clauses, in any case,
/// possibly wrapped. A screen that only says a usage limit was reached is
/// not this one.
fn account_quota(output: &[String]) -> Option<String> {
    let lower = joined(output).to_lowercase();
    if !lower.contains("usage limit reached") || !lower.contains("increase your limits to continue using codex") {
        return None;
    }
    Some(
        output
            .iter()
            .find(|line| line.to_lowercase().contains("usage limit reached"))
            .cloned()
            .unwrap_or_else(|| output.join("\n")),
    )
}

const ADD_DIR: &str = "--add-dir";
/// One configuration key, `key=value` with the value in TOML.
const CONFIG: &str = "--config";
/// Answers, for one run, the review Codex asks of every unreviewed hook;
/// asked at the terminal it would take the brief for its answer.
const HOOKS_REVIEWED: &str = "--dangerously-bypass-hook-trust";
const MODEL: &str = "--model";

/// The host user's own Codex configuration.
const USER_CONFIG: &str = ".codex/config.toml";
/// What a session takes of [`USER_CONFIG`]: its model, unless the kit names
/// one, and how hard that model thinks. Not a kept file: Codex writes its
/// own state into the kept configuration.
const HOST_MODEL: [&str; 2] = ["model", "model_reasoning_effort"];

const USER_DIR: &str = "CODEX_HOME";

/// Codex's kept user directory links the host user's login and nothing else
/// (so no hook, configuration or custom provider of theirs), and their
/// skills and rules for a session given them. A link, so a renewed login
/// stays fresh in both places. Of their configuration a session is told
/// only [`HOST_MODEL`], on its line.
const KEPT_LINKS: &[Link] = &[Link { home: ".codex/auth.json", kept: "auth.json" }];

/// The key that says, per directory, whether Codex loads what it holds of
/// Codex's own; untold, Codex asks at its terminal. Given as one table: a
/// dotted key is cut at every dot, and paths hold dots.
const DIRECTORIES: &str = "projects";
const HOOKS: &str = "hooks";
const BEFORE_A_CALL: &str = "PreToolUse";
/// The events at which a session's state changes, besides `BEFORE_A_CALL`:
/// each runs `REPORT`.
const STATE_EVENTS: [&str; 7] =
    ["SessionStart", "UserPromptSubmit", "PermissionRequest", "PostToolUse", "SubagentStart", "SubagentStop", "Stop"];
/// Seconds Codex waits on one report.
const REPORT_TIMEOUT: u64 = 10;
/// Nothing one session learned is carried to the next on this host.
const NO_MEMORY: &str = "features.memories=false";
/// Leaves out the skills Codex carries itself.
const NO_CARRIED_SKILLS: &str = "skills.bundled.enabled=false";

/// The key naming the fallback rules files: the one every harness loads.
const RULES_FILES: &str = "project_doc_fallback_filenames";
/// No root markers: Codex loads only the start directory's rules, not those
/// of every directory above it.
const NO_ROOT: &str = "project_root_markers=[]";
/// Text given to the model as a developer's: how Codex is told rules from
/// outside its start directory.
const TOLD: &str = "developer_instructions";
const TOLD_OPENS: &str = "factorium started you, and gives you the rules below. You work under \
     them as you do under the rules of the directory you started in.";
const REPO_S_OWN: &str = "The repo's own rules";

/// Tells orca of the session's state, through the hook orca installs for
/// Codex, where it did. It prints nothing and succeeds: Codex takes a hook's
/// output for an answer, and only the guard answers.
const REPORT: &str = "hook=\"${HOME-}/.orca/agent-hooks/codex-hook.sh\"; if [ -x \"$hook\" ]; \
     then /bin/sh \"$hook\"; else cat; fi >/dev/null 2>&1; exit 0";

/// `text` as a TOML string, quotes and all.
fn toml_text(text: &str) -> String {
    toml::Value::from(text).to_string()
}

/// The key that has Codex load what `dir` holds of its own: `dir` as a
/// key, quoted as TOML quotes one.
fn trusted(dir: &str) -> String {
    let trust = toml::Table::from_iter([("trust_level".to_string(), toml::Value::from("trusted"))]);
    format!("{DIRECTORIES}={}", toml::Value::Table(toml::Table::from_iter([(dir.to_string(), trust.into())])))
}

/// The guard before every tool call, and `report` at every state change, as
/// one configuration key. Codex adds them to the start directory's own hooks.
fn added_hooks(guard: &str, report: &str) -> String {
    let guard = format!("{{type=\"command\",command={}}}", toml_text(guard));
    let report = format!("{{type=\"command\",command={},timeout={REPORT_TIMEOUT}}}", toml_text(report));
    let mut hooks = format!("{HOOKS}={{{BEFORE_A_CALL}=[{{hooks=[{guard},{report}]}}]");
    for event in STATE_EVENTS {
        hooks.push_str(&format!(",{event}=[{{hooks=[{report}]}}]"));
    }
    hooks.push('}');
    hooks
}

/// The host user's model settings, as configuration keys: none where their
/// configuration is missing or not TOML, as Codex would not start on it.
fn host_model(start: &Start) -> Vec<String> {
    let text = std::fs::read_to_string(start.user_home.join(USER_CONFIG)).unwrap_or_default();
    let Ok(config) = text.parse::<toml::Table>() else { return Vec::new() };
    let keys = HOST_MODEL.into_iter().filter(|key| !(*key == "model" && start.model.is_some()));
    keys.filter_map(|key| config.get(key).filter(|value| value.is_str()).map(|value| format!("{key}={value}")))
        .collect()
}

fn rules_files() -> String {
    format!("{RULES_FILES}=[{}]", toml_text(RULES))
}

/// The repo's own rules, read from `file`, as one configuration key.
fn told(file: &str, text: &str) -> String {
    let repo = format!("\n\n# {REPO_S_OWN}: {file}\n\n<rules>\n{}\n</rules>", text.trim_end());
    format!("{TOLD}={}", toml_text(&format!("{TOLD_OPENS}{repo}")))
}

/// Sets a session's goal and starts its first turn (codex-cli 0.166.0).
/// While it is active Codex begins another turn each time one ends short.
fn goal(brief: &str) -> String {
    format!("/goal {}", crate::brief::goal_objective(brief))
}

/// Answers both questions Codex asks before loading a directory's own
/// configuration.
fn trust(line: Line, dir: &str) -> Line {
    line.arg(HOOKS_REVIEWED).flag(CONFIG, &trusted(dir))
}

/// No memories carried between sessions, no bundled skills.
fn isolated(line: Line) -> Line {
    line.arg(CONFIG).arg(NO_MEMORY).arg(CONFIG).arg(NO_CARRIED_SKILLS)
}

/// A session file is under `SESSIONS`, named to end with its thread id and
/// `SESSION_ENDS`.
const SESSIONS: &str = "sessions";

/// A shared Codex home holds every worker's sessions. A file must name
/// the worktree in its header or open with the brief when started elsewhere.
fn records(cwd: &str, text: &str, brief: &str) -> bool {
    let Some(meta) = json_lines(text).find(|v| v["type"] == "session_meta") else { return false };
    let recorded = meta["payload"]["cwd"].as_str().unwrap_or("");
    session::same_cwd(recorded, cwd) || names_brief(text, brief)
}

/// The user's words, whether Codex wrote a message or a user event.
fn user_message(value: &Value) -> Option<Vec<&str>> {
    let payload = &value["payload"];
    let user = (value["type"] == "event_msg" && payload["type"] == "user_message")
        || (value["type"] == "response_item" && payload["type"] == "message" && payload["role"] == "user");
    user.then(|| session::user_texts(value))
}

/// Only the opening prompt after Codex's setup can name the brief. Codex
/// may record the goal as an objective or pass the command through literally.
fn names_brief(text: &str, brief: &str) -> bool {
    for value in json_lines(text) {
        let payload = &value["payload"];
        if value["type"] == "event_msg" && payload["type"] == "thread_goal_updated" {
            return payload["goal"]["objective"] == crate::brief::goal_objective(brief);
        }
        if matches!(payload["type"].as_str(), Some("task_complete" | "turn_aborted")) {
            return false;
        }
        if let Some(words) = user_message(&value) {
            if words.iter().all(|s| s.starts_with("# AGENTS.md instructions") || s.starts_with("<environment_context>"))
            {
                continue;
            }
            return matches!(words.as_slice(), [said] if *said == goal(brief) || *said == crate::brief::brief_pointer(brief));
        }
        if value["type"] == "response_item"
            && payload["role"] != "developer"
            && payload["role"] != "system"
            && (payload["role"] == "assistant" || payload["type"] != "message")
        {
            return false;
        }
    }
    false
}

fn note(value: &Value) -> Option<Note> {
    let payload = &value["payload"];
    match payload["type"].as_str()? {
        "task_started" => {
            let at = session::number_at(payload["started_at"].as_u64(), value["timestamp"].as_str())?;
            Some(Note { marker: Marker::Start, at, child: false })
        }
        "task_complete" => {
            let at = session::number_at(payload["completed_at"].as_u64(), value["timestamp"].as_str())?;
            Some(Note { marker: Marker::End, at, child: false })
        }
        "turn_aborted" => {
            let at = session::parse_iso(value["timestamp"].as_str()?)?;
            Some(Note { marker: Marker::End, at, child: false })
        }
        _ => None,
    }
}

/// Codex asked one question headless (`codex exec`, read in codex-cli
/// 0.169.0): the question on stdin, its events as JSON lines. Not kept, no
/// configuration, rules or project docs read, no memories or carried skills,
/// a read-only sandbox, and every tool it lets be turned off turned off;
/// those it still offers (`exec`, `spawn_agent`) fail closed, as a run
/// asked to use them showed.
const HEADLESS: crate::ask::Headless = crate::ask::Headless {
    flags: "exec --ephemeral --ignore-user-config --ignore-rules --skip-git-repo-check --sandbox read-only \
            --config features.memories=false --config skills.bundled.enabled=false \
            --config project_doc_max_bytes=0 --config 'web_search=\"disabled\"' \
            --disable shell_tool --disable unified_exec --disable code_mode_host --disable multi_agent \
            --disable apps --disable plugins --disable hooks --disable browser_use --disable computer_use \
            --disable in_app_browser --disable image_generation --disable view_image --disable sleep_tool \
            --disable goals --disable tool_suggest --disable skill_search --json -",
    model: MODEL,
    again: None,
    files: crate::ask::no_files,
    read: asked,
    stand_in: asked_stand_in,
};

/// What `codex exec --json` printed: the thread in `thread.started`, its
/// last `agent_message`, the tokens in `turn.completed`; a `turn.failed` or
/// no completed turn is why it did not answer. Its events name no model:
/// the kit's, else `default`, as the worker's id says one.
fn asked(out: &str, model: Option<&str>) -> Result<Asked, String> {
    let events: Vec<serde_json::Value> = out.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
    let of = |kind: &'static str| events.iter().filter(move |e| e["type"] == kind);
    if let Some(failed) = of("turn.failed").next_back() {
        return Err(format!("codex failed: {}", failed["error"]["message"].as_str().unwrap_or(out.trim())));
    }
    let session = of("thread.started")
        .find_map(|e| e["thread_id"].as_str())
        .ok_or_else(|| format!("codex named no thread: {out}"))?;
    let usage = &of("turn.completed").next_back().ok_or_else(|| format!("codex completed no turn: {out}"))?["usage"];
    let items = of("item.completed").map(|e| &e["item"]).filter(|i| i["type"] == "agent_message");
    let text =
        items.filter_map(|i| i["text"].as_str()).next_back().ok_or_else(|| format!("codex answered nothing: {out}"))?;
    let n = |field: &str| usage[field].as_u64().unwrap_or(0);
    let (tokens_in, tokens_out) = (n("input_tokens"), n("output_tokens"));
    let model = model.unwrap_or("default").to_string();
    Ok(Asked { session: session.into(), model, text: text.into(), tokens_in, tokens_out })
}

fn asked_stand_in(a: &Asked) -> String {
    let lines = [
        json!({"type": "thread.started", "thread_id": a.session}),
        json!({"type": "turn.started"}),
        json!({"type": "item.completed", "item": {"id": "item_0", "type": "agent_message", "text": a.text}}),
        json!({"type": "turn.completed", "usage": {"input_tokens": a.tokens_in, "cached_input_tokens": 0, "output_tokens": a.tokens_out}}),
    ];
    lines.iter().map(|l| format!("{l}\n")).collect()
}

/// Codex, as a harness: what its module says of it.
pub(super) struct Codex;

impl Kind for Codex {
    const KEY: &'static str = "codex";
    const LOGIN: Login = Login::Machine { user_dir: USER_DIR };
    const USER_HOME: Option<&'static str> = None;
    const KEPT_LINKS: &'static [Link] = KEPT_LINKS;
    /// No approval prompts, no sandbox.
    const PROGRAM: &'static str = "codex";
    const STOCK_ARGUMENTS: &'static str = "--dangerously-bypass-approvals-and-sandbox";
    const ASKS_FIRST: Option<&'static str> = None;
    const SHOWS_UP: Option<&'static str> = None;
    const ASKS_MIDWAY: &'static [Dialog] = &[];
    const ENVIRONMENT: &'static [&'static str] = &[];
    const CONVERSATION: Option<&'static str> = Some("CODEX_THREAD_ID");
    const REFUSED: u8 = 2;
    /// Escape.
    const INTERRUPT: &'static str = "\x1b";
    const HEADLESS: Option<crate::ask::Headless> = Some(HEADLESS);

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

    fn environment(line: Line, start: &Start) -> Line {
        line.set(USER_DIR, start.home.dir())
    }

    /// `line` with the worktree added, hooks reviewed and the start
    /// directory trusted, its rules and none above them, the told rules, the
    /// guard and the report, isolation, the host's model settings, and the
    /// kit's model.
    fn added(line: Line, start: &Start) -> Line {
        let line = trust(line.flag(ADD_DIR, start.worktree), start.dir);
        let line = line.flag(CONFIG, &rules_files()).flag(CONFIG, NO_ROOT);
        let repo = std::path::Path::new(start.worktree).join(RULES);
        let told = std::fs::read_to_string(&repo).ok().map(|text| told(&repo.to_string_lossy(), &text));
        let line = line.flag_if(CONFIG, told.as_deref());
        let mut line = isolated(line.flag(CONFIG, &added_hooks(&start.hook_asked(Harness::Codex), REPORT)));
        for key in host_model(start) {
            line = line.flag(CONFIG, &key);
        }
        line.flag_if(MODEL, start.model)
    }

    /// The brief set as the session's goal.
    fn briefed(line: String, brief: &str) -> (String, Option<String>) {
        (line, Some(goal(brief)))
    }

    /// The shell tool. `apply_patch` is handed a `command` too, and is another.
    fn call<'de, D: Deserializer<'de>>(described: D) -> Result<Call, D::Error> {
        super::tool_call(described, "Bash")
    }

    fn stopped(screen: &[String]) -> Option<Stop> {
        account_quota(screen)
            .map(|said| Stop::Quota(said, None))
            .or_else(|| task_refusal(screen).or_else(|| capacity_stop(screen)).map(Stop::Refused))
    }

    /// Every JSONL file under [`SESSIONS`]; each file says its worktree.
    fn layout(_start: &str, _cwd: &str) -> Layout {
        Layout::Tree { dir: SESSIONS.into(), extension: "jsonl" }
    }

    fn could_record(cwd: &str, text: &str, brief: &str) -> bool {
        session::names_cwd_or_brief(cwd, text, brief)
    }

    fn recorded_turn(cwd: &str, text: &str, brief: &str) -> Option<Turn> {
        if !records(cwd, text, brief) {
            return None;
        }
        let notes: Vec<_> = json_lines(text).filter_map(|v| note(&v)).collect();
        crate::turn::latest(&notes)
    }

    /// The session a stand-in writes for this turn.
    fn stand_in(cwd: &str, brief: &str, open: bool, at: u64) -> String {
        let iso = session::format_iso(at);
        let meta = json!({"cwd": cwd, "id": "factorium"});
        let body = format!("{}\n", json!({"timestamp": iso, "type": "session_meta", "payload": meta}));
        body + &stand_in_turn(&goal(brief), open, at)
    }

    const SPENT: Option<super::ReadSpent> = Some(spent);

    fn prompted(handed: &super::Handed, text: &str, said: &str, since: u64) -> Option<bool> {
        Some(
            records(&handed.cwd, text, &handed.brief)
                && json_lines(text).any(|v| {
                    user_message(&v).is_some_and(|words| words == [said])
                        && v["timestamp"].as_str().and_then(session::parse_iso).is_some_and(|at| at >= since)
                }),
        )
    }

    fn took(_cwd: &str, said: &str, at: u64) -> Option<String> {
        Some(stand_in_turn(said, false, at))
    }
}

fn stand_in_turn(said: &str, open: bool, at: u64) -> String {
    let iso = session::format_iso(at);
    let started = json!({"type": "task_started", "started_at": at, "turn_id": "factorium"});
    let mut body = format!("{}\n", json!({"timestamp": iso, "type": "event_msg", "payload": started}));
    let input = json!({"type": "input_text", "text": said});
    let message = json!({"type": "message", "role": "user", "content": [input]});
    body += &format!("{}\n", json!({"timestamp": iso, "type": "response_item", "payload": message}));
    if !open {
        let usage = json!({"input_tokens": 15, "cached_input_tokens": 7, "output_tokens": 11});
        let counted = json!({"type": "token_count", "info": {"total_token_usage": usage}});
        body += &format!("{}\n", json!({"timestamp": iso, "type": "event_msg", "payload": counted}));
        let done = json!({"type": "task_complete", "completed_at": at, "turn_id": "factorium"});
        body += &format!("{}\n", json!({"timestamp": iso, "type": "event_msg", "payload": done}));
    }
    body
}

/// Both records carry cumulative thread totals. Input includes cached
/// tokens and output includes reasoning, so take the last total once.
fn spent(text: &str) -> (u64, u64) {
    json_lines(text)
        .filter_map(|v| {
            let p = &v["payload"];
            let total = match v["type"].as_str()? {
                "token_usage_record" => &p["thread_token_usage"],
                "event_msg" if p["type"] == "token_count" => &p["info"]["total_token_usage"],
                _ => return None,
            };
            Some((total["input_tokens"].as_u64()?, total["output_tokens"].as_u64()?))
        })
        .last()
        .unwrap_or_default()
}
