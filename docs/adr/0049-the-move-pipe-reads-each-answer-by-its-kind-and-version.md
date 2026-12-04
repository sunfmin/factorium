# 49. The move pipe reads each answer by its kind and version

Status: accepted

## Context

The move pipe (0048) joins three commands on two hosts: `issue move`
prints the issue, `issue take` there reads it, `issue moved` here reads
take's answer. Take read move's answer with serde's default, which ignores
a field it does not know; moved read take's answer by its keys, with no
type at all. Neither answer named what it was. The two hosts may run other
versions of factorium, so a field renamed on one side was read wrong, or
not at all, on the other, and nothing said so.

agent-cli's rule `compose` (`agent-cli help compose`) asks of an answer
another program reads that it names its kind and its format's version, and
of its reader that it refuses an unknown kind, version or field, through
the runtime's one reader, `agent_cli_runtime::input`.

## Decision

- factorium keeps `compose`: it depends on `agent-cli-runtime` at the rev
  of `agent-help`, with the feature `input` alone.
- Move's answer is `factorium.moved`, take's `factorium.taken`, each at
  version 1, printed with its kind and version beside its fields. Each is
  a type of its own, read strictly: take and moved refuse with the
  runtime's codes, `bad_input`, `unknown_kind`, `unknown_version`,
  `unknown_field`.
- `bad_move` and `not_taken` keep one meaning: the command before in the
  pipe printed a refusal of its own.
- Take and moved read their answer from a file argument, or stdin for
  `-`, which is the default, so the pipe written before still runs.

## Consequences

- A version that renames, removes or changes the meaning of a field of
  either answer raises its version. A host on the other version then
  refuses the move with `unknown_version`, changing nothing on either
  side; both hosts are brought to one version and the pipe runs again.
- An answer of one kind cannot be given to the other command: take's
  answer piped into take is refused, not read as a move.
