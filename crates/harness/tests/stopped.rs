//! What a session's screen says stopped it, as each harness reads its own
//! screen's words.

use factorium_harness::{Harness, Stop, Wall};

fn screen(lines: &[&str]) -> Vec<String> {
    lines.iter().map(|l| (*l).to_string()).collect()
}

/// Kimi Code's 5-hour limit is a kimi session's quota, kept as the line that
/// says so; wrapped at a word's end, which no one line holds, as the
/// limit's own words. Without its provider prefix, or on another
/// harness's screen, it is not.
#[test]
fn kimi_s_five_hour_usage_limit_is_its_quota_wrapped_or_not() {
    let kimi = Harness::read("kimi").unwrap();
    let line = "[provider.api_error] 429 You've reached your 5-hour usage limit. Resets at 21:00.";
    let quota = |s: &str| Some(Stop::Quota(s.into(), None));
    assert_eq!(kimi.stopped(&screen(&["> fix it", line, "~/w  k3"])), quota(line), "on one line");
    let cut = line.find("usage").unwrap();
    let limit = "[provider.api_error] 429 You've reached your 5-hour usage limit";
    assert_eq!(kimi.stopped(&screen(&[&line[..cut], &line[cut..]])), quota(limit), "wrapped at a word's end");
    assert_eq!(kimi.stopped(&screen(&["You've reached your 5-hour usage limit"])), None, "no provider prefix");
    assert_eq!(Harness::read("pi").unwrap().stopped(&screen(&[line])), None, "not pi's quota");
}

/// agy's quota is its engine's limit, reset as its screen says, its words
/// with the error's id; wrapped, the reset is read on the next row. With no
/// reset given, its account is used up. On another harness's screen it is
/// not.
#[test]
fn agy_s_quota_is_its_engine_s_limit_with_its_reset() {
    let agy = Harness::read("agy").unwrap();
    let line =
        "⚠ Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 2h50m4s.";
    let id = "Error ID: baec577a-1";
    let limit = |said: &str, ms: i64| Some(Stop::Limit { said: said.into(), resets_in_ms: ms, window: None });
    let at = (2 * 3600 + 50 * 60 + 4) * 1000;
    assert_eq!(agy.stopped(&screen(&["> go on", line, id, ""])), limit(&format!("{line} {id}"), at), "with its id");
    let cut = line.find("Resets").unwrap();
    let wrapped = screen(&[&line[..cut], &line[cut..]]);
    assert_eq!(agy.stopped(&wrapped), limit(line[..cut].trim(), at), "wrapped");
    let untold = "⚠ Individual quota reached. Please upgrade your subscription.";
    assert_eq!(agy.stopped(&screen(&[untold])), Some(Stop::Quota(untold.into(), None)), "no reset given");
    let days = "⚠ Individual quota reached. Resets in 1d3h.";
    assert_eq!(agy.stopped(&screen(&[days])), limit(days, 27 * 3_600_000), "in days");
    assert_eq!(agy.stopped(&screen(&["> fix it", "~/w"])), None);
    assert_eq!(Harness::read("pi").unwrap().stopped(&screen(&[line])), None, "not pi's");
}

/// agy 1.5.17's quota of its Claude-and-GPT group ("Third-party", seen on
/// a horizon-labs worker 2026-11-26) is a limit too, reset as its screen
/// says, wrapped at the terminal's width as agy 1.5.14's: the group's 5-hour
/// window (`3p-5h`) for a reset within five hours, its weekly one past it.
#[test]
fn agy_s_third_party_quota_is_its_claude_and_gpt_window_s_limit() {
    let agy = Harness::read("agy").unwrap();
    let wrapped = screen(&[
        "⚠ Third-party quota reached. Please switch to Gemini models or upgrade your subscription to increase",
        "your limits.",
        "Resets in 2h17m29s.",
        "Error ID: 1ccc8031-f3ad-4089-b571-ae8837833b67-61",
        "────────────────────────────────────────",
        ">",
    ]);
    let said = "⚠ Third-party quota reached. Please switch to Gemini models or upgrade your subscription to increase \
                your limits. Resets in 2h17m29s. Error ID: 1ccc8031-f3ad-4089-b571-ae8837833b67-61";
    let at = (2 * 3600 + 17 * 60 + 29) * 1000;
    let limit = |said: &str, ms: i64, window| Some(Stop::Limit { said: said.into(), resets_in_ms: ms, window });
    assert_eq!(agy.stopped(&wrapped), limit(said, at, Some("3p-5h")), "wrapped, within five hours");
    let weekly = "⚠ Third-party quota reached. Resets in 3d4h.";
    assert_eq!(agy.stopped(&screen(&[weekly])), limit(weekly, 76 * 3_600_000, Some("3p-weekly")), "past five hours");
    let individual = screen(&[
        "⚠ Individual quota reached. Please upgrade your subscription to increase your",
        "limits. Resets in 2h50m4s.",
        "Error ID: baec577a-f31f-4b6e-8719-29962abbe30f-121",
    ]);
    let said = "⚠ Individual quota reached. Please upgrade your subscription to increase your \
                limits. Resets in 2h50m4s. Error ID: baec577a-f31f-4b6e-8719-29962abbe30f-121";
    assert_eq!(agy.stopped(&individual), limit(said, (2 * 3600 + 50 * 60 + 4) * 1000, None), "1.5.14's, as before");
}

/// Claude Code's usage-limit dialog (seen on eight workers 2026-12-06): its
/// account used up, until the time its "continue automatically at" option
/// names on the host's clock; wrapped as well. Without that option, used up
/// with no time; with only one of its two lines, or both only quoted in
/// prose (a watch's report, seen 2026-12-18), or rows with no number, no
/// limit at all.
#[test]
fn claude_code_s_usage_limit_dialog_is_its_account_used_up_until_its_reset() {
    let claude = Harness::read("claude-code").unwrap();
    let stop = "  ❯ 1. Stop and wait for limit to reset";
    let wait = "    2. Wait here, then continue automatically at Dec 8 at 6am";
    let credits = "    3. Switch to usage credits";
    let dialog = screen(&["  What do you want to do?", stop, wait, credits, "  Enter to confirm · Esc to cancel"]);
    let until = |said: &str, at| Some(Stop::Quota(said.into(), Some(at)));
    let dec8 = Wall { date: Some((12, 8)), minute: 6 * 60 };
    assert_eq!(claude.stopped(&dialog), until(stop.trim(), dec8), "as seen");
    let cut = wait.find("at Dec").unwrap();
    let wrapped = screen(&[stop, &wait[..cut], &wait[cut..], credits]);
    assert_eq!(claude.stopped(&wrapped), until(stop.trim(), dec8), "wrapped");
    let today = screen(&[stop, "    2. Wait here, then continue automatically at 6:30pm", credits]);
    assert_eq!(claude.stopped(&today), until(stop.trim(), Wall { date: None, minute: 18 * 60 + 30 }), "no date");
    assert_eq!(claude.stopped(&screen(&[stop, credits])), Some(Stop::Quota(stop.trim().into(), None)), "no time");
    assert_eq!(claude.stopped(&screen(&[stop, "~/w"])), None, "no credits line");
    assert_eq!(claude.stopped(&screen(&[credits, "> fix it"])), None, "no stop line");
    let quoted = screen(&[
        "  Claude Code's old limit dialog, where both \"Stop and wait for limit to reset\"",
        "  and \"Switch to usage credits\" must be on screen",
    ]);
    assert_eq!(claude.stopped(&quoted), None, "only quoted");
    let unnumbered = screen(&["  . Stop and wait for limit to reset", "  . Switch to usage credits"]);
    assert_eq!(claude.stopped(&unnumbered), None, "unnumbered");
    assert_eq!(Harness::read("codex").unwrap().stopped(&dialog), None, "not codex's");
}

/// Claude Code's usage limit as one status line, not the dialog (seen on
/// two tide-xcode workers 2026-12-18): its engine paused until the time the
/// line names on the host's clock, wrapped as well, going on by itself.
/// Once its "Usage limit reset" line follows, with no time, or only quoted
/// in a row that does not open with it, no stop.
#[test]
fn claude_code_s_usage_limit_line_is_its_engine_paused_until_its_reset() {
    let claude = Harness::read("claude-code").unwrap();
    let reached = "∷ Usage limit reached · set to continue automatically at 6:50am";
    let cooked = "✻ Cooked for 54s · done 4:56 AM";
    let paused = |said: &str| Some(Stop::Paused { said: said.into(), until: Wall { date: None, minute: 6 * 60 + 50 } });
    assert_eq!(claude.stopped(&screen(&[reached, "", cooked, "> "])), paused(reached), "as seen");
    let cut = reached.find("automatically").unwrap();
    let wrapped = screen(&[&reached[..cut], &reached[cut..], cooked]);
    assert_eq!(claude.stopped(&wrapped), paused(reached[..cut].trim()), "wrapped");
    let reset = "∷ Usage limit reset · Continuing automatically";
    assert_eq!(claude.stopped(&screen(&[reached, cooked, reset])), None, "reset");
    assert_eq!(claude.stopped(&screen(&["∷ Usage limit reached", cooked])), None, "no time");
    let quoted = format!("    let line = \"{reached}\";");
    assert_eq!(claude.stopped(&screen(&[&quoted, cooked])), None, "only quoted");
    assert_eq!(Harness::read("codex").unwrap().stopped(&screen(&[reached])), None, "not codex's");
}

#[test]
fn claude_code_s_reset_without_am_or_pm_needs_a_valid_24_hour_clock() {
    let reset = |time| format!("⚠ Usage limit reached · limit resets {time}");
    let last = reset("23:59");
    assert_eq!(
        Harness::ClaudeCode.stopped(&screen(&[&last])),
        Some(Stop::Paused { said: last, until: Wall { date: None, minute: 23 * 60 + 59 } })
    );
    for time in ["23", "24:00", "23:60", "13:00pm"] {
        assert_eq!(Harness::ClaudeCode.stopped(&screen(&[&reset(time)])), None, "{time}");
    }
}

#[test]
fn claude_code_s_limit_footer_does_not_hide_its_pause() {
    let claude = Harness::read("claude-code").unwrap();
    let reached = "∷ Usage limit reached again · set to continue automatically at 6:50pm";
    let footer = "  ⚠ Usage limit reached · limit resets 6:50pm";
    let continuing = "    Continuing automatically at 6:50pm · esc to cancel · /usage-credits to";
    let reset = "∷ Usage limit reset · Continuing automatically";
    let paused =
        |said: &str| Some(Stop::Paused { said: said.into(), until: Wall { date: None, minute: 18 * 60 + 50 } });
    let stop = |rows: &[&str]| claude.stopped(&screen(rows));
    assert_eq!(stop(&[reached, footer, continuing]), paused(reached));
    assert_eq!(stop(&[reached]), paused(reached), "again");
    let first = "∷ Usage limit";
    assert_eq!(stop(&[first, " reached again · set to continue", " automatically at", " 6:50 pm"]), paused(first));
    assert_eq!(stop(&[reached, first, " reset · Continuing automatically"]), None);
    assert_eq!(stop(&[footer, continuing]), paused(footer.trim()), "only the footer remains");
    let wrapped = "⚠ Usage limit reached · limit";
    assert_eq!(stop(&[wrapped, "  resets", "  6:50pm", continuing]), paused(wrapped));
    assert_eq!(stop(&[reached, footer, continuing, reset]), None);
    assert_eq!(stop(&[reached, reset, footer, continuing]), None, "the footer outlasted its pause");
    assert_eq!(stop(&[reset, reached, footer]), paused(reached), "a new pause");
    assert_eq!(stop(&[&format!("  ⎿  {reached}"), &format!("> {footer}"), continuing]), None);
    assert_eq!(stop(&["∷ Usage limit reached", "it said continue automatically at 6:50pm"]), None);
    assert_eq!(stop(&[reached, &format!("the next line will be {reset}")]), paused(reached));
}
