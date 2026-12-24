# 86. A permission prompt in a session is refused by its hook

Status: accepted

## Context

Claude Code asks for permission even with its prompts skipped: of a removal
of a critical path, and of a shell command it cannot read, a subagent's too.
A session has nobody to answer. One worker stood at such a prompt 57
minutes, inside a wait it had declared, so nothing looked at it.

Claude Code runs its `PermissionRequest` hooks when it is about to ask, and a
hook may deny the call with a message. On 2.1.358 the same command, run by a
subagent, stood at the prompt without the hook; with it the subagent was
refused within seconds and the turn went on.

## Decision

- Each Claude Code session factorium starts carries a hook that denies
  whatever would be asked, and says to write the command plainer.
- It never allows, and the variable that turns the check off is not set: what
  the prompt guards against is a removal nobody read.
- The owner's chat session does not carry it: he can answer there.

## Consequences

- No screen is read for this prompt, so none that quotes it is mistaken for one.
- A prompt Claude Code opens without running the hook (a sandboxed command's
  network request) still stands, and is found as any silent session is.
