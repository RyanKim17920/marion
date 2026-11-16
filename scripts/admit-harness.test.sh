#!/bin/sh
# scripts/admit-harness.sh against a scratch copy of two row shapes: a built-in row's
# `program: Some("<h>")` and an ACP adapter's `Release::Handshake { program: "<h>", ... }`. Run by
# CI's lint job; prints each case and fails on any that disagrees.

set -eu

here=$(cd "$(dirname "$0")" && pwd)
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
fails=0
mkdir -p "$dir/scripts" "$dir/crates/marion-harness/src"
cp "$here/admit-harness.sh" "$dir/scripts/"
rows=$dir/crates/marion-harness/src

reset() {
	cat > "$rows/row.rs" <<'EOF'
pub const SPEC: HarnessSpec = HarnessSpec {
    program: Some("tool"),
    // The releases measured.
    verified: &["1.0.0"],
};
EOF
	cat > "$rows/acp.rs" <<'EOF'
pub const AGENT: Agent = Agent {
    release: Release::Handshake {
        program: "tool-acp",
        verified: &["2.0.0"],
    },
};
pub const NEXT: Agent = Agent {
    release: Release::Handshake {
        program: "other-acp",
        verified: &[],
    },
};
EOF
}

# expect <exit> <label> <file> <wanted list> <args...>: the script's exit, and the list it leaves.
expect() {
	want=$1 label=$2 file=$3 list=$4
	shift 4
	reset
	got=0
	out=$("$dir/scripts/admit-harness.sh" "$@" 2>&1) || got=$?
	if [ "$got" -eq "$want" ] && grep -qF "verified: &[$list]" "$rows/$file"; then
		printf 'ok   %-48s exit %s\n' "$label" "$got"
	else
		printf 'FAIL %-48s exit %s, wanted %s: %s\n%s\n' "$label" "$got" "$want" "$out" \
			"$(cat "$rows/$file")"
		fails=$((fails + 1))
	fi
}

expect 0 "a row's newer release" row.rs '"1.0.0", "1.1.0"' tool 1.1.0
expect 0 "an adapter's newer release, by its program" acp.rs '"2.0.0", "2.1.0"' tool-acp 2.1.0
expect 0 "an adapter with no release listed yet" acp.rs '"0.1.0"' other-acp 0.1.0
expect 1 "a release not newer is refused" acp.rs '"2.0.0"' tool-acp 1.9.0
expect 2 "a program no row runs" row.rs '"1.0.0"' nothing 1.0.0
expect 2 "a program named twice" row.rs '"1.0.0"' tool 1.1.0 tool 1.2.0
expect 2 "a name that is a flag" row.rs '"1.0.0"' -x 1.0.0

if [ "$fails" -ne 0 ]; then
	echo "admit-harness: $fails case(s) failed"
	exit 1
fi
echo "admit-harness: all cases pass"
