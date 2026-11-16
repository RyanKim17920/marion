#!/bin/sh
# scripts/canary-refusals.sh against canned `cargo test` logs. Run by CI's lint job; prints each
# case and fails on any that disagrees.

set -eu

cd "$(dirname "$0")"
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
fails=0

# expect <exit> <label> <log text> [<harness> <version> ...]: the log gets the canary's closing
# line, except under <exit> 3, which stands for exit 2 on a log cut short before it.
expect() {
	want=$1 label=$2
	printf '%s\n' "$3" > "$dir/log"
	if [ "$want" -ne 3 ]; then
		echo "canary: cargo test exited 101" >> "$dir/log"
	else
		want=2
	fi
	shift 3
	got=0
	out=$(./canary-refusals.sh "$dir/log" "$@" 2>&1) || got=$?
	if [ "$got" -eq "$want" ]; then
		printf 'ok   %-44s exit %s\n' "$label" "$got"
	else
		printf 'FAIL %-44s exit %s, wanted %s: %s\n' "$label" "$got" "$want" "$out"
		fails=$((fails + 1))
	fi
}

# shellcheck disable=SC2016
refusal='`codex --version` reports 0.169.0, which codex'\''s row does not list (["0.159.2"]), and conformance did NOT admit codex 0.169.0: P-tui FAIL.
A cell that drives 0.169.0 and reports a result attributed to the listed releases is the silent pass this gate rules out; the conformance battery is the basic test that admits it.'

green='running 2 tests
test a ... ok
test b ... ok

test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s'

refused="running 2 tests
test cross::codex_root ... FAILED
test claude_only ... ok

failures:

---- cross::codex_root stdout ----

thread 'cross::codex_root' (4242) panicked at crates/marion-testsupport/src/lib.rs:656:44:
$refusal
stack backtrace:

failures:
    cross::codex_root

test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.00s

error: test failed, to rerun pass \`-p marion-supervisor --test cross_product\`"

other="running 1 test
test adapter::tests::classify ... FAILED

thread 'adapter::tests::classify' (7) panicked at crates/marion-harness/src/adapter.rs:2185:17:
assertion \`left == right\` failed: cline 429

test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.10s

error: test failed, to rerun pass \`-p marion-harness --lib\`"

expect 0 "a green log" "$green" claude 2.1.325
expect 0 "only gate refusals" "$refused" claude 2.1.325 opencode 1.19.5
expect 0 "only gate refusals, a panic with no thread id" \
	"$(printf '%s\n' "$refused" | sed 's/ (4242) panicked/ panicked/')" claude 2.1.325
expect 1 "a refused release among the pairs" "$refused" codex 0.169.0
expect 1 "another failure beside the refusals" "$refused
$other" claude 2.1.325
expect 1 "a test that also panicked on something else" "$refused
thread 'cross::codex_root' (4243) panicked at src/x.rs:1:1:
boom" claude 2.1.325
expect 1 "a refusal naming another program's row" \
	"$(printf '%s\n' "$refused" | sed "s/which codex's row/which claude's row/")" claude 2.1.325
# shellcheck disable=SC2016
adapter=$(printf '%s\n' "$refused" | sed 's/^`codex --version` reports 0.169.0, which codex/`codex-acp initialize` reports 1.14.0, which codex-acp/')
expect 0 "an adapter's release refused off its handshake" "$adapter" claude 2.1.325
expect 1 "an adapter refused off its handshake among the pairs" "$adapter" codex-acp 1.14.0
expect 1 "a handshake refusal naming another program's row" \
	"$(printf '%s\n' "$adapter" | sed "s/which codex-acp's row/which codex's row/")" claude 2.1.325
# shellcheck disable=SC2016
expect 1 "an unidentified binary, not an unlisted release" \
	"$(printf '%s\n' "$refused" | sed 's/^`codex --version` reports .*/`codex --version` printed nothing this can read a version out of/')" claude 2.1.325
expect 1 "a binary that died without a result" "$green
error: test failed, to rerun pass \`-p marion-supervisor --test it_live\`" claude 2.1.325
expect 1 "a failed count with no named test" \
	"$(printf '%s\n' "$refused" | sed 's/1 passed; 1 failed/0 passed; 2 failed/')" claude 2.1.325
expect 1 "a compile error" "$green
error[E0425]: cannot find value \`x\` in this scope
error: could not compile \`marion-core\`" claude 2.1.325
expect 3 "a log cut short" "$green" claude 2.1.325
expect 2 "a log with no test result" "error: could not compile \`marion-core\`" claude 2.1.325

usage=0
./canary-refusals.sh "$dir/missing" >/dev/null 2>&1 || usage=$?
if [ "$usage" -ne 2 ]; then
	echo "FAIL a missing log is exit 2, got $usage"
	fails=$((fails + 1))
fi

if [ "$fails" -ne 0 ]; then
	echo "canary-refusals: $fails case(s) failed"
	exit 1
fi
echo "canary-refusals: all cases pass"
