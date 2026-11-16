#!/bin/sh
# Did the canary's strict suite fail only because the gate refused releases the conformance battery
# did not admit? The canary's `admit` job asks this before listing anything, so one harness whose
# release fails its basic tests (and so fails every test that drives it, by design) does not hold
# back the releases of every other harness.
#
# Usage: scripts/canary-refusals.sh <matrix.log> [<harness> <version> ...]
#
# <matrix.log> is `cargo test --workspace --no-fail-fast` output, ended by the canary's own line
# `canary: cargo test exited <status>` (a log without it was cut short: a timeout, a dead runner);
# the pairs are the releases about to be listed. Every failing test must have panicked with the
# gate's refusal of an unlisted release (`\`codex --version\` reports 0.169.0, which codex's row
# does not list ...`, or `\`codex-acp initialize\` reports ...` for an adapter whose handshake
# states its release) and with nothing else, every failed target must have its
# `test result: FAILED` line, the failed counts must add up, and no refused release may be among
# the pairs. Anything else (a compile error, a
# crashed test binary, any other panic, a log cut short) is a failure this cannot attribute to one
# harness, so nothing is listed.
#
# Prints each refused release as `refused <harness> <version>`. Exits 0 when every failure is
# explained that way (a green log included), 1 when one is not, naming why on stderr, 2 when the
# log is missing, cut short or holds no test result at all.

set -eu

log=${1:?usage: canary-refusals.sh <matrix.log> [<harness> <version> ...]}
shift
if [ ! -s "$log" ]; then
	echo "canary-refusals: no test log at $log" >&2
	exit 2
fi

LC_ALL=C awk -v pairs="$*" '
function fail(why) { print "canary-refusals: " why > "/dev/stderr"; bad = 1 }
BEGIN {
	n = split(pairs, p, " ")
	for (i = 1; i + 1 <= n; i += 2) listing[p[i] " " p[i + 1]] = 1
	# A release is read with --version, or for an ACP adapter off its initialize answer.
	gate = "^`[a-z][a-z0-9-]* (--version|initialize)` reports [0-9][0-9A-Za-z.+-]*, which [a-z][a-z0-9-]*.s row does not list "
}
# The message is the line after `panicked at`, and belongs to the thread named on it.
panicked != "" {
	if (match($0, gate)) {
		prog = substr($0, 2, index($0, " ") - 2)
		rest = substr($0, index($0, " reports ") + 9)
		ver = substr(rest, 1, index(rest, ",") - 1)
		if (index(rest, ", which " prog "\047s row does not list ") == length(ver) + 1) {
			refused[panicked] = 1
			release[prog " " ver] = 1
		} else {
			other[panicked] = 1
		}
	} else {
		other[panicked] = 1
	}
	panicked = ""
	next
}
/^thread \047[^\047]*\047( \([0-9]+\))? panicked at / {
	s = substr($0, 9)
	panicked = substr(s, 1, index(s, "\047") - 1)
	next
}
/^test .* \.\.\. FAILED$/ {
	name = substr($0, 6, length($0) - 5 - length(" ... FAILED"))
	if (!(name in failed)) { failed[name] = 1; nfailed++ }
	next
}
/^test result: / {
	results++
	if ($3 == "FAILED.") {
		failed_results++
		if (match($0, /; [0-9]+ failed;/)) counted += substr($0, RSTART + 2, RLENGTH - 10)
	}
	next
}
/^error: test failed, to rerun pass / { rerun++; next }
/^canary: cargo test exited [0-9]+$/ { ended = 1; next }
/^error: [0-9]+ targets? failed:$/ { next }
/^error/ { fail("cargo said: " $0) }
END {
	if (!ended) { print "canary-refusals: the log has no line naming the exit of cargo test; it was cut short" > "/dev/stderr"; exit 2 }
	if (results == 0) { print "canary-refusals: the log holds no test result" > "/dev/stderr"; exit 2 }
	if (rerun != failed_results)
		fail(rerun " target(s) failed but " failed_results " printed a failed result (a test binary died?)")
	if (counted != nfailed)
		fail("the results count " counted " failed test(s), the log names " nfailed)
	for (t in failed) {
		if (!(t in refused)) fail("test " t " failed on something other than the gate")
		else if (t in other) fail("test " t " panicked on the gate and on something else")
	}
	for (r in release) {
		if (r in listing) fail(r " was refused by the gate, so it cannot be listed")
		print "refused " r
	}
	exit bad
}
' "$log"
