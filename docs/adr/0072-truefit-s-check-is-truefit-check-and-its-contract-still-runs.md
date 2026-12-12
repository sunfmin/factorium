# 72. truefit's check is `truefit check`, and a gate on `truefit contract` still runs it

Status: accepted

## Context

factorium finds a fit its gate never runs by the fit's call. truefit's was
`truefit contract`, which runs the stand-ins' cases alone. truefit is
gaining one entry, `truefit check`, that runs the contract, checks the
stand-ins' coverage and the promises (truefit's ADR 0002,
`https://github.com/sunfmin/truefit/blob/main/docs/adr/0002-a-promise-registry-ties-each-promise-to-its-check-up-a-fixed-ladder.md`):
what the gate runs by default should be all of it.

The owner, 2026-12-12, asking why truefit's defaults were not all in place:
「你再看一下，是什么原因是truefit哪里做得不好，才让默认没有全部实现起来」;
to the recommendations (one `truefit check`; a stand-in or a promise left
unregistered refused; a real run's record stale by content; the host a real
run is checked on named; generators wiring it by default):
「都按照你的推荐开票吧」.

Of the 32 repos with a `truefit.toml` in one host's clones on that day, 30
gates ran `truefit contract`, none `truefit check`, and 2 neither. Rerun, in
the directory holding the clones:

```sh
for d in */; do [ -f "$d/truefit.toml" ] || continue
  f=$(cat "$d"/gate.sh "$d"/factorium.toml 2>/dev/null | sed 's/\(^\|[[:space:]]\)#.*//')
  echo "${d%/}: $(echo "$f" | grep -oE 'truefit (check|contract)( --real)?' | sort -u | tr '\n' ' ')"
done
```

## Decision

- truefit's call is `truefit check`: what `checkout show` gives as `call`,
  and what doctor's `unrun:` finding says to add.
- A gate that makes only `truefit contract` runs truefit: `checkout show`
  gives `state: legacy` and what it `runs`, and doctor a quiet `legacy:`
  finding (shown, starting no round of the watch) that says what the
  contract leaves out and to replace it with `truefit check`. Treated as
  unrun, the 30 gates above would each have started the watch at once.
- A gate that makes both runs the contract twice: `run` with `also`, and a
  quiet `twice:` finding to drop `truefit contract`.
- A truefit call counts only as a command of its own, outside a shell
  comment: not a longer word (`truefit checks`, `mytruefit check`), not
  `truefit next` or `truefit promise`, not a run with `--real`, which is a
  person's against the real system. slimfit's and docfit's calls are found
  by their text, as before, and `[gate.left_out]` is unchanged.
- factorium recognises `truefit check` by its words and needs no truefit
  that has it. Each repo moves its own gate; factorium changes none.

## Consequences

- doctor lists a quiet `legacy:` line per repo still on the contract until
  its gate moves; the lines go as the generators and the repos switch.
- Once no gate runs `truefit contract`, the legacy call and its state can be
  removed, a change of its own.
