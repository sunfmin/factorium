//! The `factorium` binary, the process edge: the command line ([`cli`]) in,
//! the guard hook answered before any database, the caller's permission,
//! the daemon's signals, the one [`App`] call's answer out as JSON. A
//! refusal prints `{"error": {"code", "message"}}` and exits 1; a heavy
//! command run by hand and `issue wait` exit with the `code` they answer,
//! never 0 when they answer `ok: false`.
//!
//! Who runs a command, and what each may run, is [`Caller`]'s to say.

mod cli;

agent_help::binary!("factorium");

use std::io::{Read, Write};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use cli::{Cli, HeavyCmd, IssueCmd, Top, WorkerCmd};
use factorium::host::Machine;
use factorium::{Answer, App, Caller, Refusal, store};
use serde_json::json;

async fn run(cli: Cli, caller: Caller) -> Answer {
    let db = store(&cli.db, |name| std::env::var_os(name))?;
    let data = factorium::Data::of(&db).root().to_path_buf();
    let app = App::open(&db, caller.by(), Arc::new(Machine::new(data)))?;
    // Whoever runs factorium first after a boot loads the service launchd
    // did not (factorium#287), but the daemon and what ends or starts it.
    let revived = !matches!(cli.command, Top::Run | Top::Stop | Top::Service(_))
        && match app.service_revive() {
            Ok(Some(target)) => {
                eprintln!("factorium: launchd did not hold the service and no daemon ran; loaded {target}");
                true
            }
            Ok(None) => false,
            Err(e) => {
                eprintln!("factorium: the service is installed and not loaded, and loading it failed: {e}");
                false
            }
        };
    // Whoever runs factorium hears that no daemon runs, but the daemon,
    // what ends or starts it, doctor, which names it as a finding, and
    // `changes`, a read of the log that needs none.
    if !revived
        && !matches!(cli.command, Top::Run | Top::Stop | Top::Service(_) | Top::Doctor | Top::Changes { .. })
        && let Some(why) = app.daemon_down().await
    {
        eprintln!("factorium: no daemon runs ({why}): nothing lands, starts or is watched; see `factorium doctor`");
    }
    match cli.command {
        Top::Run => app.run(&*stopped_by_signals()?, factorium::handed_lock()).await,
        command => command.answer(&app, &caller).await,
    }
}

/// A flag set when SIGTERM (stop, launchd) or SIGINT arrives, so the daemon
/// ends in order, not mid-write: the handlers are in place before its first
/// tick.
fn stopped_by_signals() -> Answer<Arc<AtomicBool>> {
    use tokio::signal::unix::{SignalKind, signal};
    let fail = |e: std::io::Error| Refusal::new("io", e.to_string());
    let (mut term, mut int) =
        (signal(SignalKind::terminate()).map_err(fail)?, signal(SignalKind::interrupt()).map_err(fail)?);
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    tokio::spawn(async move {
        tokio::select! { _ = term.recv() => {}, _ = int.recv() => {} }
        flag.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    Ok(stop)
}

fn main() -> ExitCode {
    // Every `--help` answers from the manual (`cli::manual`); one that
    // cannot be assembled is refused, as `agent_help::check` refuses it in
    // the tests.
    let command = match cli::manual().clap() {
        Ok(command) => command,
        Err(broken) => {
            println!("{:#}", json!({ "error": Refusal::new("manual", broken.to_string()) }));
            return ExitCode::FAILURE;
        }
    };
    let matches = command.get_matches();
    let cli = cli::parsed(&matches).unwrap_or_else(|e| e.exit());
    if let Top::Guard { harness } = &cli.command {
        // The guard hook: the tool call on stdin, refused with the code its harness reads.
        let mut payload = String::new();
        let _ = std::io::stdin().read_to_string(&mut payload);
        let Err((code, why)) = Caller::here().guard(harness, &payload) else { return ExitCode::SUCCESS };
        eprintln!("factorium refuses this: {why}");
        return ExitCode::from(code);
    }
    if let Top::Help { of } = &cli.command {
        return match cli::help(of) {
            Ok(markdown) => {
                // Its reader gone (`| head`), it ends quietly.
                let _ = std::io::stdout().write_all(markdown.as_bytes());
                ExitCode::SUCCESS
            }
            Err(refusal) => {
                println!("{:#}", json!({ "error": refusal }));
                ExitCode::FAILURE
            }
        };
    }
    // A daemon swaps to a new binary by exec, as the same pid: the children
    // the image before it left running are reaped, before it starts any.
    if matches!(cli.command, Top::Run) {
        factorium::host::procs::reap_inherited();
    }
    // These exit with the `code` they answer: the command's, or where the issues waited on ended.
    let exclusive = matches!(
        cli.command,
        Top::Worker(WorkerCmd::Exclusive { .. }) | Top::Heavy(HeavyCmd::Run { .. }) | Top::Issue(IssueCmd::Wait { .. })
    );
    // A stream: its events printed as they come; its reader gone, it ends quietly.
    let stream = matches!(cli.command, Top::Changes { follow: true, .. });
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("a tokio runtime");
    let caller = Caller::here();
    let (top, sub) = matches.subcommand().map_or(("", ""), |(top, m)| (top, m.subcommand_name().unwrap_or("")));
    let answer = caller.may_run(top, sub);
    match answer.and_then(|()| runtime.block_on(run(cli, caller))) {
        Ok(_) if stream => ExitCode::SUCCESS,
        Ok(answer) => {
            println!("{answer:#}");
            if exclusive {
                return ExitCode::from(exit_status(&answer));
            }
            // Doctor that cannot read the store answers that finding, and fails.
            if answer.get("unreadable").is_some() {
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        Err(refusal) if stream => {
            println!("{}", json!({ "error": refusal }));
            ExitCode::FAILURE
        }
        Err(refusal) => {
            println!("{:#}", json!({ "error": refusal }));
            ExitCode::FAILURE
        }
    }
}

/// The exit status of an answer that carries a `code`: that code, but 1 when it has none (ended
/// by a signal) or when the answer is `ok: false` with code 0 (a command cut short that caught
/// the TERM and exited 0), so the status alone never says a run that did not finish did.
fn exit_status(answer: &serde_json::Value) -> u8 {
    match (answer["ok"].as_bool(), answer["code"].as_i64()) {
        (Some(false), Some(0)) | (_, None) => 1,
        (_, Some(code)) => code.clamp(0, 255) as u8,
    }
}

#[cfg(test)]
mod tests {
    use super::exit_status;
    use serde_json::json;

    #[test]
    fn a_run_not_ok_never_exits_0() {
        assert_eq!(exit_status(&json!({ "ok": true, "code": 0 })), 0, "finished");
        assert_eq!(exit_status(&json!({ "ok": false, "code": 3 })), 3, "its own failure");
        assert_eq!(exit_status(&json!({ "ok": false, "code": null })), 1, "ended by a signal");
        assert_eq!(exit_status(&json!({ "ok": false, "code": 0 })), 1, "cut short, it caught TERM and exited 0");
        assert_eq!(exit_status(&json!({ "code": 0 })), 0, "issue wait answers no ok");
    }
}
