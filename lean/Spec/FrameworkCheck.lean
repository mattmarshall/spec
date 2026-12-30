/-
FrameworkCheck — entry point for spec's spec-framework lean_test.

Imports every framework module so a single `lean_test` compiles the whole
set (Authoring.Door transitively pulls Proposal → Op; Schema and the
emitters are independent roots). Not exported for consumers — it only
exists to give the lean_test a root entry.
-/
import Spec.Corpus.Schema
import Spec.Corpus.Inference
import Spec.Emit.TtlEmit
import Spec.Emit.MdEmit
import Spec.Emit.TierVocab
import Spec.Authoring.Door
import Spec.Logic.Core
import Spec.Logic.InferenceRulesProofs
-- ⛔ MUST stay. `lean_test` DOES NOT CHECK PROOFS on its own: a `sorry` is a
-- *warning* and `lean` exits 0, so a file proving anything `by sorry` passes a
-- `lean_test` cleanly. Measured on this repo, not inferred. This option turns
-- `declaration uses 'sorry'` into a hard error; //lean:audit_proofs_test asserts
-- every source still carries it, so it cannot be removed one file at a time.
set_option warningAsError true

/-! `RuleFields` has no user in this tree, so this checks the way consumers use
it: with their own action and scope types, and extended with their own field. -/
namespace Spec.FrameworkCheck

open Spec.Corpus.Schema

private inductive Action where
  | reportConflict
  deriving DecidableEq, Repr

private inductive Scope where
  | read | write
  deriving DecidableEq, Repr

private structure ExtendedFields extends RuleFields Action Scope where
  restates : Option String := none
  deriving Repr

private def rules : List ExtendedFields := [
  { statement := "b0", action := .reportConflict },
  { statement := "b1", action := .reportConflict, appliesTo := [.write]
    diagnosticCodes := ["X0001"], invariantId := some "one-location"
    restates := some "b0" }
]

example : rules.map (·.appliesTo) = [[], [.write]] := rfl
example : rules.map (·.invariantId) = [none, some "one-location"] := rfl

end Spec.FrameworkCheck
