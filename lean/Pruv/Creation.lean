/-!
# Requests that create a record once

One route that creates records, and any number of requests to it in flight. A
request carries an idempotency key. The same request sent again carries the
same key.

What a key stands for here is the key together with the other columns of its
unique index, such as the tenant. A retry has the same values for all of them.
-/

namespace Pruv.Creation

structure Route where
  /-- Stores the key that the request carries. -/
  storesKey : Bool
  /-- Looks for a record with that key before it creates one. -/
  looksFirst : Bool
  /-- Nothing can happen between the look and the insert. -/
  atomic : Bool
  /-- The database refuses a second record with the same key. -/
  unique : Bool
deriving DecidableEq

structure Row where
  /-- What the key column holds. `none`: nothing that a retry would repeat. -/
  key : Option Nat
  /-- The key of the request that made this record through the route. Only the
  law looks at this: no column holds it, and no code can read it. -/
  madeFor : Option Nat
  deleted : Bool
deriving DecidableEq

inductive Phase where
  | waiting
  /-- Has looked, and found no record with its key. -/
  | missed
  | done
deriving DecidableEq

structure Request where
  key : Nat
  phase : Phase
deriving DecidableEq

structure World where
  rows : List Row
  requests : List Request

inductive Action where
  | arrive (key : Nat)
  | look (request : Nat)
  | insert (request : Nat)

/-- Whether some record has this key in its column. -/
def taken (rows : List Row) (key : Nat) : Bool :=
  rows.any fun r => r.key == some key && !r.deleted

/-- Whether a request has come to its insert. One that has to look first has
looked, and found nothing. -/
def Request.ready (a : Route) (r : Request) : Bool :=
  if a.looksFirst && !a.atomic then r.phase == .missed else r.phase == .waiting

/-- Whether an insert comes to nothing: a route that looks at the very moment it
inserts finds the earlier record, or a unique index refuses the new one. -/
def Route.stops (a : Route) (rows : List Row) (key : Nat) : Bool :=
  taken rows key && ((a.looksFirst && a.atomic) || (a.unique && a.storesKey))

def next (a : Route) (w : World) : Action → Option World
  | .arrive key => some { w with requests := w.requests ++ [⟨key, .waiting⟩] }
  | .look q =>
    match w.requests[q]? with
    | none => none
    | some r =>
      if r.phase = .waiting ∧ a.looksFirst = true ∧ a.atomic = false then
        some { w with requests := w.requests.set q { r with phase := if taken w.rows r.key then .done else .missed } }
      else none
  | .insert q =>
    match w.requests[q]? with
    | none => none
    | some r =>
      if r.ready a then
        if a.stops w.rows r.key then
          some { w with requests := w.requests.set q { r with phase := .done } }
        else some {
          rows := w.rows ++ [⟨if a.storesKey then some r.key else none, some r.key, false⟩]
          requests := w.requests.set q { r with phase := .done } }
      else none

/-- What code outside the model may do: add and delete records, and change
anything but the key. -/
def Keeps (old new : List Row) : Prop :=
  (∀ (i : Nat) (r : Row), old[i]? = some r →
    ∃ r' : Row, new[i]? = some r' ∧ r'.key = r.key ∧ r'.madeFor = r.madeFor ∧ (r.deleted = true → r'.deleted = true)) ∧
  ∀ (i : Nat) (r' : Row), new[i]? = some r' → old[i]? = none → r'.madeFor = none

inductive Reachable (a : Route) (others : Bool) : World → Prop where
  | start (rows : List Row) : (∀ r ∈ rows, r.madeFor = none) → Reachable a others ⟨rows, []⟩
  | step {w w' : World} (x : Action) : Reachable a others w → next a w x = some w' → Reachable a others w'
  | other {w : World} (rows : List Row) :
      others = true → Reachable a others w → Keeps w.rows rows → Reachable a others { w with rows := rows }

/-- IDEMPOTENT-EFFECT-001: no two records were made for one key. -/
def Single (rows : List Row) : Prop :=
  ∀ (i j k : Nat) (r s : Row), rows[i]? = some r → rows[j]? = some s →
    r.deleted = false → s.deleted = false → r.madeFor = some k → s.madeFor = some k → i = j

/-- However often, and however close together, the same request arrives. -/
def Once (a : Route) : Prop := ∀ w, Reachable a true w → Single w.rows

/-- The route alone, without other code, can make two records for one key. -/
def Repeats (a : Route) : Prop := ∃ w, Reachable a false w ∧ ¬ Single w.rows

/-- The route stores the key, and either the database or a lock makes sure that
only one record has it. -/
def Route.single (a : Route) : Bool := a.storesKey && (a.unique || (a.looksFirst && a.atomic))

/-! ## Why it holds -/

private def Sound (w : World) : Prop :=
  (∀ (i : Nat) (r : Row) (k : Nat), w.rows[i]? = some r → r.madeFor = some k → r.key = some k) ∧ Single w.rows

private theorem not_taken {rows : List Row} {k i : Nat} {r : Row} (h : taken rows k = false)
    (hi : rows[i]? = some r) (hd : r.deleted = false) : r.key ≠ some k := by
  intro hk
  simp only [taken, List.any_eq_false] at h
  have := h r (List.mem_of_getElem? hi)
  simp [hk, hd] at this

private theorem sound_next {a : Route} {w w' : World} {x : Action} (ha : a.single = true)
    (h : Sound w) (hx : next a w x = some w') : Sound w' := by
  obtain ⟨hkey, hone⟩ := h
  have hstore : a.storesKey = true := by simp [Route.single] at ha; exact ha.1
  cases x with
  | arrive key => simp [next] at hx; subst hx; exact ⟨hkey, hone⟩
  | look q =>
    simp only [next] at hx
    split at hx
    · simp at hx
    · split at hx <;> simp at hx
      subst hx
      exact ⟨hkey, hone⟩
  | insert q =>
    simp only [next] at hx
    split at hx
    · simp at hx
    · rename_i r hr
      split at hx
      · split at hx
        · simp at hx; subst hx; exact ⟨hkey, hone⟩
        · rename_i hfree
          simp at hx
          subst hx
          have hfree : taken w.rows r.key = false := by
            simp [Route.single, hstore] at ha
            cases ht : taken w.rows r.key with
            | false => rfl
            | true =>
              exfalso
              apply hfree
              rcases ha with hu | ⟨h1, h2⟩
              · simp [Route.stops, ht, hu, hstore]
              · simp [Route.stops, ht, h1, h2]
          -- Any row is an old one, or the new one at the end.
          have cases_row : ∀ {i : Nat} {s : Row},
              (w.rows ++ [⟨some r.key, some r.key, false⟩])[i]? = some s →
              w.rows[i]? = some s ∨ (i = w.rows.length ∧ s = ⟨some r.key, some r.key, false⟩) := by
            intro i s hi
            rcases Nat.lt_trichotomy i w.rows.length with hlt | heq | hgt
            · left; rwa [List.getElem?_append_left hlt] at hi
            · right; subst heq; simp at hi; exact ⟨rfl, hi.symm⟩
            · rw [List.getElem?_append_right (Nat.le_of_lt hgt)] at hi
              have : i - w.rows.length ≠ 0 := by omega
              simp [this] at hi
          refine ⟨fun i s k hi hm => ?_, fun i j k s t hi hj hs ht hsk htk => ?_⟩
          · rcases cases_row hi with hi | ⟨_, rfl⟩
            · exact hkey i s k hi hm
            · simpa using hm
          · rcases cases_row hi with hi | ⟨hi, rfl⟩ <;> rcases cases_row hj with hj | ⟨hj, rfl⟩
            · exact hone i j k s t hi hj hs ht hsk htk
            · simp at htk
              subst htk
              exact absurd (hkey i s _ hi hsk) (not_taken hfree hi hs)
            · simp at hsk
              subst hsk
              exact absurd (hkey j t _ hj htk) (not_taken hfree hj ht)
            · omega
      · simp at hx

private theorem sound_of_reachable {a : Route} {others : Bool} {w : World} (ha : a.single = true)
    (h : Reachable a others w) : Sound w := by
  induction h with
  | start rows hnew =>
    have none_made : ∀ {i : Nat} {r : Row}, rows[i]? = some r → r.madeFor = none :=
      fun hi => hnew _ (List.mem_of_getElem? hi)
    exact ⟨fun i r k hi hm => by simp [none_made hi] at hm,
      fun i j k r s hi _ _ _ hm _ => by simp [none_made hi] at hm⟩
  | step x _ hx ih => exact sound_next ha ih hx
  | @other w rows _ _ hk ih =>
    obtain ⟨hold, hadd⟩ := hk
    -- A record made by the route was there before.
    have was : ∀ {i k : Nat} {r : Row}, rows[i]? = some r → r.madeFor = some k →
        ∃ o, w.rows[i]? = some o ∧ r.key = o.key ∧ o.madeFor = some k ∧ (o.deleted = true → r.deleted = true) := by
      intro i k r hi hm
      cases hw : w.rows[i]? with
      | none => simp [hadd i r hi hw] at hm
      | some o =>
        obtain ⟨r', h1, h2, h3, h4⟩ := hold i o hw
        rw [hi] at h1
        cases h1
        exact ⟨o, rfl, h2, h3 ▸ hm, h4⟩
    refine ⟨fun i r k hi hm => ?_, fun i j k r s hi hj hr hs hm hn => ?_⟩
    · obtain ⟨o, h1, h2, h3, _⟩ := was hi hm
      rw [h2]
      exact ih.1 i o k h1 h3
    · obtain ⟨o, h1, _, h3, h4⟩ := was hi hm
      obtain ⟨p, g1, _, g3, g4⟩ := was hj hn
      refine ih.2 i j k o p h1 g1 ?_ ?_ h3 g3
      · cases hd : o.deleted with
        | false => rfl
        | true => simp [h4 hd] at hr
      · cases hd : p.deleted with
        | false => rfl
        | true => simp [g4 hd] at hs

/-- Such a route makes one record for one key, for any number of requests in
any order. -/
theorem once {a : Route} (h : a.single = true) : Once a :=
  fun _ hw => (sound_of_reachable h hw).2

/-! ## How it breaks -/

def run (a : Route) (w : World) : List Action → Option World
  | [] => some w
  | x :: xs =>
    match next a w x with
    | none => none
    | some w' => run a w' xs

private theorem reachable_run {a : Route} {others : Bool} {w w' : World} {xs : List Action}
    (h : Reachable a others w) (hr : run a w xs = some w') : Reachable a others w' := by
  induction xs generalizing w with
  | nil => simp [run] at hr; exact hr ▸ h
  | cons x xs ih =>
    simp only [run] at hr
    split at hr
    · simp at hr
    · rename_i w'' hx
      exact ih (.step x h hx) hr

/-- Plays the actions on an empty table, and looks at its first two rows. -/
def replay (a : Route) (actions : List Action) : Bool :=
  match run a ⟨[], []⟩ actions with
  | some ⟨r :: s :: _, _⟩ => r.madeFor.isSome && r.madeFor == s.madeFor && !r.deleted && !s.deleted
  | _ => false

theorem repeats {a : Route} (actions : List Action) (h : replay a actions = true) : Repeats a := by
  simp only [replay] at h
  split at h
  · rename_i r s rest requests hw
    simp at h
    obtain ⟨⟨⟨hsome, heq⟩, hr⟩, hs⟩ := h
    refine ⟨_, reachable_run (.start [] (by simp)) hw, fun hone => ?_⟩
    obtain ⟨k, hk⟩ := Option.isSome_iff_exists.mp hsome
    have := hone 0 1 k r s rfl rfl hr hs hk (heq ▸ hk)
    omega
  · simp at h

/-- Every such route can make a record at all, so `Once` is not empty talk. -/
theorem makes (a : Route) : ∃ w, Reachable a false w ∧ ∃ r ∈ w.rows, r.madeFor = some 0 ∧ r.deleted = false := by
  obtain ⟨stores, looks, atomic, unique⟩ := a
  cases stores <;> cases looks <;> cases atomic <;> cases unique <;>
    first
    | exact ⟨_, reachable_run (xs := [.arrive 0, .insert 0]) (.start [] (by simp)) rfl, _, .head _, rfl, rfl⟩
    | exact ⟨_, reachable_run (xs := [.arrive 0, .look 0, .insert 0]) (.start [] (by simp)) rfl, _, .head _, rfl, rfl⟩

theorem Repeats.not_once {a : Route} (h : Repeats a) : ¬ Once a := by
  intro hall
  obtain ⟨w, hw, hn⟩ := h
  have open_world : ∀ {w}, Reachable a false w → Reachable a true w := by
    intro w hw
    induction hw with
    | start rows h => exact .start rows h
    | step x _ hx ih => exact .step x ih hx
    | other rows ho => simp at ho
  exact hn (hall w (open_world hw))

/-- The condition is exact: a route that does not meet it does repeat. -/
theorem once_iff {a : Route} : Once a ↔ a.single = true := by
  refine ⟨fun h => ?_, once⟩
  cases hs : a.single with
  | true => rfl
  | false =>
    exfalso
    obtain ⟨stores, looks, atomic, unique⟩ := a
    -- One request after the other is enough when nothing finds the first
    -- record. Otherwise both look before either inserts.
    cases stores <;> cases looks <;> cases atomic <;> cases unique <;> simp [Route.single] at hs <;>
      first
      | exact (repeats [.arrive 0, .arrive 0, .insert 0, .insert 1] (by decide)).not_once h
      | exact (repeats [.arrive 0, .arrive 0, .look 0, .look 1, .insert 0, .insert 1] (by decide)).not_once h

end Pruv.Creation
