#!/usr/bin/env bash
# Show that audit_proofs.sh rejects what it exists to reject. The audit passing
# on a clean tree says nothing about that, and it once let `private axiom` by.

set -uo pipefail

audit="$1"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/lean/Spec"
src="$tmp/lean/Spec/Probe.lean"
printf 'TOTAL 0\n' > "$tmp/axiom_baseline.txt"
failures=0

# expect <pass|fail> <description> <lean source>
expect() {
  printf 'set_option warningAsError true\n%s\n' "$3" > "$src"
  local got=pass
  out=$(bash "$audit" "$src" "$tmp/axiom_baseline.txt" 2>&1) || got=fail
  if [ "$got" = "$1" ]; then
    echo "ok    $2"
  else
    echo "FAIL  $2: expected $1, got $got"
    printf '%s\n' "$out" | sed 's/^/      /'
    failures=$((failures + 1))
  fi
}

expect fail 'plain axiom' 'axiom p : 1 = 2'
expect fail 'indented axiom' '  axiom p : 1 = 2'
expect fail 'private axiom' 'private axiom p : 1 = 2'
expect fail 'protected axiom' 'protected axiom Foo.p : 1 = 2'
expect fail 'noncomputable axiom' 'noncomputable axiom p : Nat'
expect fail 'attribute on the same line' '@[simp] axiom p : 1 = 2'
expect fail 'name on the next line' $'axiom\n  p : 1 = 2'
expect fail 'after a doc comment' '/-- doc -/ axiom p : 1 = 2'
expect fail 'after another command' 'namespace A axiom p : 1 = 2'
expect fail 'after a nested comment' $'/- a /- b -/ c -/\naxiom p : 1 = 2'
expect fail 'between comment marks in strings' $'def a := "/-"\naxiom p : 1 = 2\ndef b := "-/"'
expect fail 'after a quote character literal' $'def q := \'"\'\naxiom p : 1 = 2\ndef r := \'"\''
expect fail 'sorry' 'theorem p : 1 = 2 := by sorry'
expect fail 'sorry between comment marks in strings' $'def a := "/-"\ntheorem p : 1 = 2 := by sorry\ndef b := "-/"'
expect fail 'native_decide' 'theorem p : 1 = 1 := by native_decide'

expect pass 'no axioms' 'theorem p : 1 = 1 := rfl'
expect pass 'the word in a line comment' '-- axiom p, by sorry'
expect pass 'the word in a nested comment' '/- a /- b -/ axiom p by sorry -/'
expect pass 'the word in a string' 'def s := "axiom p : 1 = 2"'
expect pass 'names that contain the word' $'theorem my_axiom : 1 = 1 := rfl\n#print axioms my_axiom'

[ "$failures" -eq 0 ]
