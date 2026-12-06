//! What factorium knows of each harness it starts sessions in — Claude Code,
//! pi, Codex, DSH, Kimi Code, Grok and Antigravity CLI: how a session of each
//! starts and is handed its brief, how its hook is asked about a tool call,
//! where it keeps its session and which lines start or end a turn, which
//! screen words mean a quota or a refusal, and the name of the machine an
//! engine account's bound login names. Whoever starts a session says what it is started with (`Start`);
//! nothing here knows why.

pub mod account;
mod ask;
mod brief;
mod chat;
mod harness;
mod line;
mod screen;
mod start;
mod turn;

pub use ask::{Ask, Asked};
pub use chat::{Asking, Chat, Ending, Given, Question, SessionTurn, Turns};
pub use harness::{Call, Handed, Harness, Stop, Wall, Which};
pub use line::{quoted, secrets_file};
pub use start::{Home, Kept, Launch, RULES, SKILLS, Start};
pub use turn::Turn;
