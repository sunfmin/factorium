#!/bin/sh
# Checks `margin.sh --landing` without TLC (gate.sh runs it): truefit is
# faked, answering each model's states from $FAKE/<name> and logging each
# model it runs. A landing (a merge, as factorium's) that grows a model past
# half again its record is red; one within its record passes, running only
# the models whose spec or config it changes; one that changes no model runs
# none; off a merge, HEAD's changes since origin/proving are judged.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
mkdir -p "$t/bin" "$t/fake" "$t/repo/models"
cp "$here/margin.sh" "$t/repo/models/"
cat >"$t/bin/truefit" <<'FAKE'
#!/bin/sh
echo "$2" >>"$FAKE/calls"
printf '{"models":[{"name":"%s","result":"passes","states":%s,"seconds":1,"limit":60}]}\n' "$2" "$(cat "$FAKE/$2")"
FAKE
chmod +x "$t/bin/truefit"
export PATH="$t/bin:$PATH" FAKE="$t/fake"
cd "$t/repo"
cat >truefit.toml <<'TOML'
[[model]]
name = "a"
spec = "models/A.tla"
config = "models/A.cfg"
[[model]]
name = "b"
spec = "models/A.tla"
config = "models/B.cfg"
[model.trace]
x = 'r.x'
TOML
echo '{"a": 100, "b": 100}' >models/margin.json
echo 100 >"$FAKE/a"; echo 100 >"$FAKE/b"
touch models/A.tla models/A.cfg models/B.cfg src
git init -q -b proving . && git add -A
git -c user.name=t -c user.email=t@t commit -qm base
fail() { echo "margin-test: $*" >&2; exit 1; }
# landing <file> <change>: a branch changing <file>, merged onto proving as a
# landing is (--no-ff, "Land …"); then margin.sh --landing, stderr in $t/err.
landing() {
  git checkout -q proving
  git checkout -q -b work && echo "$2" >>"$1" && git -c user.name=t -c user.email=t@t commit -qam "$2"
  git checkout -q proving
  git -c user.name=t -c user.email=t@t merge -q --no-ff -m "Land $2" work
  git branch -qD work
  rm -f "$FAKE/calls"
  models/margin.sh --landing >/dev/null 2>"$t/err"
}

# Grown past half again its record: red, naming it.
echo 151 >"$FAKE/a"
if landing models/A.cfg grow-a; then fail "a past half again its record passed"; fi
grep -q 'a: 151 states, past half again its record of 100' "$t/err" || fail "red without naming a: $(cat "$t/err")"
[ "$(cat "$FAKE/calls")" = a ] || fail "ran $(cat "$FAKE/calls"), not a alone"

# Within its record: green, the spec's change running both its models.
echo 150 >"$FAKE/a"
landing models/A.tla spec || fail "a within its record red: $(cat "$t/err")"
[ "$(sort "$FAKE/calls" | tr '\n' ' ')" = "a b " ] || fail "the spec's change ran $(cat "$FAKE/calls")"

# No model changed: none run.
echo 1000 >"$FAKE/a"
landing src code || fail "a landing changing no model red: $(cat "$t/err")"
[ ! -e "$FAKE/calls" ] || fail "a landing changing no model ran $(cat "$FAKE/calls")"

# Off a merge (a worker's own gate): HEAD's changes since origin/proving.
git update-ref refs/remotes/origin/proving proving
git checkout -q -b mine && echo own >>models/B.cfg && git -c user.name=t -c user.email=t@t commit -qam own
rm -f "$FAKE/calls"
models/margin.sh --landing >/dev/null 2>"$t/err" || fail "b within its record red: $(cat "$t/err")"
[ "$(cat "$FAKE/calls")" = b ] || fail "off a merge ran $(cat "$FAKE/calls"), not b alone"
