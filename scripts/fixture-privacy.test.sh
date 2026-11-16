#!/bin/sh
# scripts/fixture-privacy.py against a scratch $HOME whose installed skills share names with
# ordinary words. Run by CI's lint job; prints each case and fails on any that disagrees.

set -eu

cd "$(dirname "$0")"
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
fails=0

mkdir -p "$dir/home/.claude/skills"
for skill in correct orchestrate supervisor privatetool; do
	mkdir "$dir/home/.claude/skills/$skill"
done

# expect <exit> <label> <fixture text>
expect() {
	want=$1 label=$2
	printf '%s\n' "$3" > "$dir/fixture.txt"
	got=0
	out=$(HOME="$dir/home" MARION_FIXTURE_DENY=/dev/null ./fixture-privacy.py "$dir/fixture.txt" 2>&1) || got=$?
	if [ "$got" -eq "$want" ]; then
		printf 'ok   %-48s exit %s\n' "$label" "$got"
	else
		printf 'FAIL %-48s exit %s, wanted %s: %s\n' "$label" "$got" "$want" "$out"
		fails=$((fails + 1))
	fi
}

expect 0 "an installed name that is a word, in prose" \
	'the correct supervisor may orchestrate/compose tool calls'
expect 1 "the same word as a listed skill name" '{"skills": ["correct"]}'
expect 1 "another, in a tool list" '{"name": "orchestrate"}'
expect 0 "marion's own term as a JSON key" '{"supervisor": {"label": "supervisor"}}'
expect 1 "a distinctive installed name, in prose" 'loaded privatetool from the profile'

[ "$fails" -eq 0 ]
