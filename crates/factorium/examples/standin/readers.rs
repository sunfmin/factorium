//! One call of a production reader. Only the case setup knows how to
//! populate books and stores factorium would find on the host.

use std::time::Duration;

use factorium::Feishu;
use factorium::host::brew::Action;
use factorium::host::stablehand::{Book, Failed, Stablehand};
use factorium::host::{Brew, Host, Launchctl, Lightbox, Machine, Rolesmith, Slimfit};
use factorium_domain::notice::{Notice, Reply, Tap, Tell};
use factorium_domain::{mutants, pick};
use serde::Serialize;

use super::{Programs, Said, Side, Value, backend, json, made};

pub fn call(side: &Side, step: &Value, args: &[String]) -> Value {
    let machine = Machine::new(side.1.clone());
    let host: &dyn Host = match &side.0 {
        Some(fake) => fake,
        None => &machine,
    };
    let programs = host.programs();
    let arg = |i: usize| args[i].as_str();
    let optional = |i: usize| args.get(i).map(String::as_str);
    let (reader, method) = std::iter::once("backend")
        .chain(super::names())
        .find_map(|r| Some((r, step[r].as_str()?)))
        .unwrap_or_else(|| panic!("no reader in {step}"));
    let answer = match reader {
        "backend" => backend(&side.backend(), method, args),
        "stablehand" => {
            let s = Stablehand(side);
            match method {
                "pick" => {
                    let running =
                        step.get("running").map(|v| serde_json::from_value(v.clone()).unwrap()).unwrap_or_default();
                    stable(s.pick(arg(0), &args[1..], step["model"].as_str(), &running))
                }
                "account" => stable(s.account(arg(0))),
                "credential" => stable(s.credential(arg(0))),
                "commands" => stable(s.commands()),
                "set_command" => stable(s.set_command(arg(0), arg(1))),
                "limit" => stable(s.limit(arg(0), optional(1), optional(2))),
                "status" => stable(s.status()),
                // Their words and ages differ by side: that there is one is what factorium reads.
                "read" => stable(s.read(arg(0)).map(|r| json!({ "outcome": r["outcome"], "error": r["error"].is_string() }))),
                "pickable" => stable(s.pickable(args).map(|books| {
                    let shown = |b: &Book| json!({ "name": b.name, "fresh": b.fresh, "age": b.age.is_some(), "failed": b.failed.is_some() });
                    books.iter().map(shown).collect::<Vec<_>>()
                })),
                _ => panic!("no stablehand call {method}"),
            }
        }
        "brew" => {
            let brew = Brew(host);
            let formula = arg(0);
            match method {
                "installed" => json!(brew.installed(formula)),
                "newest" => json!(brew.newest(&[formula])),
                "has" => json!(brew.has(formula, arg(1))),
                // The opt link must resolve to a version Homebrew lists.
                "linked_keg" => json!(brew.linked_keg(formula).map(|(_, v)| brew.has(formula, &v))),
                "install" => made(brew.install(Action::Install, formula)),
                "upgrade" => made(brew.install(Action::Upgrade, formula)),
                _ => panic!("no brew call {method}"),
            }
        }
        "slimfit" => {
            let slimfit = Slimfit(programs);
            match method {
                "help" => made(slimfit.help(arg(0)).map(|goal| !goal.trim().is_empty())),
                "listing" => made(slimfit.listing(arg(0), optional(1)).map(|v| v.map(|l| json!(pick::names(&l))))),
                "functions" => {
                    made(slimfit.functions(arg(0), step["target"].as_str(), &args[1..]).map(|v| json!(pick::names(&v))))
                }
                "promotion" => json!(slimfit.promotion(arg(0), arg(1)).map(|v| mutants::owes(&v))),
                // Whether done is refused, and of what it names.
                "growth" => made(slimfit.growth(arg(0), arg(1)).map(|v| {
                    let refused = pick::growth_unrecorded(&v).is_some();
                    json!({ "refused": refused, "growth": v["growth"], "allowance": v["allowance"], "fix": v["fix"].is_string() })
                })),
                _ => panic!("no slimfit call {method}"),
            }
        }
        "rolesmith" => {
            let roles = Rolesmith(programs);
            match method {
                "doctor" => json!(roles.doctor(arg(0))),
                "install" => made(roles.install(arg(0)).map(|()| true)),
                _ => panic!("no rolesmith call {method}"),
            }
        }
        "launchctl" => {
            let jobs = Launchctl(programs);
            match method {
                "loaded" => json!(jobs.loaded(arg(0))),
                "bootstrap" => json!(jobs.bootstrap(arg(0), arg(1).as_ref()).is_ok()),
                "bootout" => json!(jobs.bootout(arg(0)).is_ok()),
                _ => panic!("no launchctl call {method}"),
            }
        }
        "lark-cli" => {
            let bot = Feishu { programs, owner: "ou_truefit_nobody", offset: 0, now: 0 };
            match method {
                "send" => {
                    let tell = Tell { text: "truefit".into(), ..Tell::default() };
                    json!(bot.send(&Notice::Tell(tell), arg(0)))
                }
                "reply" => {
                    let reply = Reply { to: arg(0).into(), text: "truefit".into(), markdown: step["markdown"] == true };
                    json!(bot.send(&Notice::Reply(reply), arg(1)))
                }
                "tap" => json!(bot.send(&Notice::Tap(Tap { token: arg(0).into(), card: json!({}) }), "")),
                "patch" => json!(bot.patch(arg(0), &json!({}))),
                "react" => json!(bot.react(arg(0), arg(1))),
                "since" => json!(bot.since(arg(0), 0)),
                _ => panic!("no lark-cli call {method}"),
            }
        }
        "lightbox" if method == "inbox" => json!(Lightbox(&Store(programs, arg(0))).inbox()),
        _ => panic!("no {reader} call {method}"),
    };
    json!({ (reader): method, "made": answer })
}

/// The refusal code is stable even when the two books fail for different reasons.
fn stable<T: Serialize>(answer: Result<T, Failed>) -> Value {
    json!(answer.map_err(|e| e.code))
}

/// Confine the real and fake inboxes to the case's store.
struct Store<'a>(&'a dyn Programs, &'a str);

impl Programs for Store<'_> {
    fn found(&self, program: &str) -> bool {
        self.0.found(program)
    }

    fn run(&self, program: &str, args: &[&str]) -> Said {
        self.0.run(program, &[args, &["--db", self.1]].concat())
    }

    fn run_within(&self, program: &str, args: &[&str], limit: Duration) -> Option<Said> {
        self.0.run_within(program, &[args, &["--db", self.1]].concat(), limit)
    }
}
