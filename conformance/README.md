# Conformance — one set of cases, every implementation

The safety rules in this repo are about to exist twice. `services/spec` implements
the vacuous refusal, the pending overlay and the adoption computation in Rust for
the Bazel/plugin plane; the hosted console implements the same three rules in
TypeScript because Vercel has no Rust runtime and no filesystem to append to.

**Two implementations of a safety rule diverge silently.** Not loudly — silently,
because each one keeps passing its own tests while they drift apart, and the tests
are the only thing anybody looks at. The rule that decides whether a green build
tested anything is the worst possible candidate for that.

So the cases live here, in a language nobody's implementation is written in, and
every implementation executes *these* rather than a hand-ported copy of them.
Porting the tests alongside the logic would have left two suites free to drift in
exactly the way the two implementations are.

## The files

| file | rule | executed by |
|---|---|---|
| `evaluation_cases.json` | zero is an exception, never a pass; a machine reports, never judges | `services/spec/src/evaluation.rs`, `console/lib/evaluation.ts` |
| `overlay_cases.json` | pending means *differs from the corpus*; adoption is measured against the corpus; a record the door REJECTED is never replayed | `services/spec/src/overlay.rs`, `console/lib/overlay.ts` |
| `address_cases.json` | the content address is `sha256` over `{author, ops, parent}` — and over nothing else | `console/lib/address.ts`, `services/spec/src/proposal.rs`, **and `check_conformance.py` itself** |
| `decomposition_cases.json` | what counts as a term in a requirement's prose | `tools/import/decompose.py`, `console/lib/decompose.ts` |

`address_cases.json` is the one file where a disagreement does not produce an
error anywhere. Two implementations that canonicalize differently do not fail —
they mint two permanent NAMES for one proposal, and the first symptom is a replay
that finds nothing years later. So it pins the **pre-image bytes** as well as the
digest (a digest that differs tells you only *that* they disagree; the bytes tell
you *where*), it is executed by three canonicalizers rather than two — the
checker builds the bytes itself in stdlib Python and hashes them with `hashlib`,
consulting neither implementation — and its `same_address` / `different_address`
groups carry RFC-002 §9.1 as data: the same change from three surfaces is one
name, and the read point, the author and the ORDER of the ops each are not.

Every file carries cases in **both directions**. A check only ever shown to
accept is an assertion, so each asserts what must be refused *and* what must not
be — `Vacuous` over zero records is fine, `Examined` over zero records is not, and
a suite that only proved the first would pass while the refusal was deleted. The
address file's version of that is `different_address`: without it a constant
function would satisfy every `same_address` group.

## `check_conformance.py` — why a third thing checks the other two

`//services/spec:spec_test` executes the Rust half in CI's `plugin` step. Until
2026-12-26 that step needed a credential for two private crates and was often
skipped, so a divergence introduced on the Rust side could be reported by nothing.
The crates now live in this repository and the step always runs.

`check_conformance.py` stays because it catches much of the same thing without a
Rust toolchain. It is stdlib-only Python in the idiom of
`tools/readmodel/check_wiring.py` — it regex-parses the *constants* out of the
Rust and TypeScript sources and re-derives every `evaluation_cases.json` verdict
from them independently. Deleting `"Examined"` from Rust's `POSITIVE`, or from
TypeScript's, is then a failing check on an ordinary PR with no credential and no
toolchain.

⚠ **The residual hole, stated plainly.** This checks the *data* the rule is made
of, not the code that reads it. A change to the control flow in
`evaluation::check` — reordering the guards so the zero-check becomes
unreachable, say — would leave the constants intact and pass. Only
`//services/spec:spec_test` catches that, and this is not a replacement for it.

## Running them

```sh
python3 conformance/check_conformance.py     # constants agree, verdicts re-derive
bazel test //conformance:conformance_test    # the same, as a gate
cd console && pnpm vitest run                # TypeScript executes the fixtures
bazel test //services/spec:spec_test         # Rust executes them
```

## Adding a case

Add it to the JSON and nothing else. Both implementations enumerate the file, so
a case with no counterpart fails on whichever side has not implemented it — which
is the entire point. Do not add a case to one language's suite directly.
