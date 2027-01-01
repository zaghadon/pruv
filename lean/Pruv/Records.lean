/-!
# Requests that reach stored records

A table of records, and any number of requests in flight at once. Each request
came in through a route of the app. A route is described by the few facts that
three laws depend on: whose records it lets a user reach, which states it
accepts, which it writes, and whether anything can happen between its check and
its write.

`next` is the whole meaning of the model. It is a program, so the same
definition is used to prove a law and to replay a counterexample.
-/

namespace Pruv.Records

/-- States are numbered. A generated file gives each number its name. -/
abbrev State := Nat

structure User where
  id : Nat
  tenant : Nat
  /-- Has a role that may act on records of others in the tenant. -/
  privileged : Bool
deriving DecidableEq

structure Row where
  tenant : Nat
  owner : Nat
  state : State
deriving DecidableEq

structure Route where
  /-- Tells routes apart that are otherwise alike. -/
  id : Nat
  /-- Turns away users of another tenant. -/
  sameTenant : Bool
  /-- Turns away users who neither own the record nor are privileged. -/
  ownerOnly : Bool
  /-- The states it goes on with. `none`: it does not look at the state. -/
  accepts : Option (List State)
  /-- The states it may write. Empty: it leaves the state alone. -/
  moves : List State
  /-- Nothing can happen between its check and its write: the row is locked, or
  the check is part of the statement that writes. -/
  atomic : Bool
deriving DecidableEq

/-- Whether this user may reach this record at all. -/
def Route.admits (a : Route) (u : User) (r : Row) : Bool :=
  (!a.sameTenant || u.tenant == r.tenant) && (!a.ownerOnly || u.id == r.owner || u.privileged)

def Route.takes (a : Route) (s : State) : Bool :=
  match a.accepts with
  | none => true
  | some states => states.contains s

inductive Phase where
  /-- Has arrived and checked nothing. -/
  | waiting
  /-- Has passed every check and is about to act. -/
  | passed
  | done
deriving DecidableEq

structure Request where
  via : Route
  user : User
  /-- Which record it asks for. Any user can ask for any record. -/
  row : Nat
  phase : Phase
deriving DecidableEq

/-- A request got through to a record: to read it, or to change it. -/
structure Event where
  via : Route
  user : User
  before : Row
  after : Row
deriving DecidableEq

structure World where
  rows : List Row
  requests : List Request
  log : List Event

inductive Action where
  | arrive (via : Route) (user : User) (row : Nat)
  /-- A request reads the record and decides whether to go on. -/
  | check (request : Nat)
  /-- A request acts on the record as it is now, and leaves it in state `to`. -/
  | act (request : Nat) (to : State)

/-- Whether a request may act on the record as it is now. An atomic route checks
at that very moment. Any other route relies on what it saw when it checked. -/
def Request.ready (r : Request) (row : Row) : Bool :=
  if r.via.atomic then r.phase == .waiting && r.via.admits r.user row && r.via.takes row.state
  else r.phase == .passed

/-- What one action does. `none`: it cannot happen now. -/
def next (app : List Route) (w : World) : Action → Option World
  | .arrive a u i =>
    if app.contains a then
      some { w with requests := w.requests ++ [⟨a, u, i, .waiting⟩] }
    else none
  | .check q =>
    match w.requests[q]? with
    | none => none
    | some r =>
      match w.rows[r.row]? with
      | none => none
      | some row =>
        if r.phase = .waiting ∧ r.via.atomic = false then
          let passes := r.via.admits r.user row && r.via.takes row.state
          some { w with requests := w.requests.set q { r with phase := if passes then .passed else .done } }
        else none
  | .act q to =>
    match w.requests[q]? with
    | none => none
    | some r =>
      match w.rows[r.row]? with
      | none => none
      | some row =>
        if r.ready row ∧ (to = row.state ∨ to ∈ r.via.moves) then
          some {
            rows := w.rows.set r.row { row with state := to }
            requests := w.requests.set q { r with phase := .done }
            log := w.log ++ [⟨r.via, r.user, row, { row with state := to }⟩] }
        else none

/-- What code outside the model may do to the table: anything, except give an
existing record to another tenant or owner. -/
def Keeps (old new : List Row) : Prop :=
  ∀ (i : Nat) (r : Row), old[i]? = some r → ∃ r' : Row, new[i]? = some r' ∧ r'.tenant = r.tenant ∧ r'.owner = r.owner

/-- The situations the app can get into, from any stored records, with any
requests in any order. With `others`, code outside the model runs in between. -/
inductive Reachable (app : List Route) (others : Bool) : World → Prop where
  | start (rows : List Row) : Reachable app others ⟨rows, [], []⟩
  | step {w w' : World} (x : Action) :
      Reachable app others w → next app w x = some w' → Reachable app others w'
  | other {w : World} (rows : List Row) :
      others = true → Reachable app others w → Keeps w.rows rows →
      Reachable app others { w with rows := rows }

/-! ## The laws -/

/-- TENANT-ISOLATION-001: who got through belongs to the record's tenant. -/
def sameTenant (e : Event) : Bool := e.user.tenant == e.before.tenant

/-- OBJECT-OWNERSHIP-001: who got through owns the record or is privileged. -/
def byOwner (e : Event) : Bool := e.user.id == e.before.owner || e.user.privileged

/-- LEGAL-TRANSITIONS-001: a record in a final state is still in that state. -/
def keepsFinal (final : List State) (e : Event) : Bool :=
  !final.contains e.before.state || e.after.state == e.before.state

/-- The law holds of everything that ever happens through route `a`, whatever
else runs at the same time. -/
def Always (app : List Route) (a : Route) (law : Event → Bool) : Prop :=
  ∀ w, Reachable app true w → ∀ e ∈ w.log, e.via = a → law e = true

/-- The app's own routes, and nothing else, can bring about an event through
`a` that breaks the law. -/
def Breaks (app : List Route) (a : Route) (law : Event → Bool) : Prop :=
  ∃ w, Reachable app false w ∧ ∃ e ∈ w.log, e.via = a ∧ law e = false

/-! ## Why they hold -/

/-- What is true of every event, by what its route checks. -/
private def Event.honest (e : Event) : Prop :=
  e.via.admits e.user e.before = true ∧
  (e.after.state = e.before.state ∨ e.after.state ∈ e.via.moves) ∧
  (e.via.atomic = true → e.via.takes e.before.state = true)

private def Sound (w : World) : Prop :=
  (∀ q ∈ w.requests, q.phase = .passed → ∃ r, w.rows[q.row]? = some r ∧ q.via.admits q.user r = true) ∧
  ∀ e ∈ w.log, e.honest

private theorem admits_congr {a : Route} {u : User} {r r' : Row}
    (ht : r'.tenant = r.tenant) (ho : r'.owner = r.owner) : a.admits u r' = a.admits u r := by
  simp [Route.admits, ht, ho]

private theorem sound_next {app : List Route} {w w' : World} {x : Action}
    (h : Sound w) (hx : next app w x = some w') : Sound w' := by
  obtain ⟨hq, hl⟩ := h
  cases x with
  | arrive a u i =>
    simp only [next] at hx
    split at hx <;> simp at hx
    subst hx
    refine ⟨fun q hmem hp => ?_, hl⟩
    simp only [List.mem_append, List.mem_singleton] at hmem
    rcases hmem with hmem | rfl
    · exact hq q hmem hp
    · simp at hp
  | check q =>
    simp only [next] at hx
    split at hx
    · simp at hx
    · rename_i r hr
      split at hx
      · simp at hx
      · rename_i row hrow
        split at hx <;> simp at hx
        subst hx
        refine ⟨fun p hmem hp => ?_, hl⟩
        rcases List.mem_or_eq_of_mem_set hmem with hmem | rfl
        · exact hq p hmem hp
        · refine ⟨row, hrow, ?_⟩
          by_cases hc : (r.via.admits r.user row && r.via.takes row.state) = true
          · simp at hc; exact hc.1
          · simp at hc
            simp at hp
            simp [hc hp.1] at hp
  | act q to =>
    simp only [next] at hx
    split at hx
    · simp at hx
    · rename_i r hr
      split at hx
      · simp at hx
      · rename_i row hrow
        split at hx
        · rename_i hready
          simp at hx
          subst hx
          have hmem_r : r ∈ w.requests := List.mem_of_getElem? hr
          have hadm : r.via.admits r.user row = true := by
            by_cases ha : r.via.atomic = true
            · simp [Request.ready, ha] at hready; exact hready.1.1.2
            · simp [Request.ready, ha] at hready
              obtain ⟨r', h1, h2⟩ := hq r hmem_r hready.1
              rw [hrow] at h1
              cases h1
              exact h2
          refine ⟨fun p hmem hp => ?_, fun e he => ?_⟩
          · rcases List.mem_or_eq_of_mem_set hmem with hmem | rfl
            · obtain ⟨r', h1, h2⟩ := hq p hmem hp
              by_cases hi : r.row = p.row
              · rw [← hi, hrow] at h1
                cases h1
                refine ⟨{ row with state := to }, ?_, ?_⟩
                · have hlt : r.row < w.rows.length := (List.getElem?_eq_some_iff.mp hrow).1
                  rw [← hi]
                  simp [hlt]
                · rw [admits_congr (r := row) (r' := { row with state := to }) rfl rfl]; exact h2
              · refine ⟨r', ?_, h2⟩
                simp [List.getElem?_set_ne hi, h1]
            · simp at hp
          · simp only [List.mem_append, List.mem_singleton] at he
            rcases he with he | rfl
            · exact hl e he
            · refine ⟨hadm, ?_, fun ha => ?_⟩
              · simpa using hready.2
              · simp at ha
                simp [Request.ready, ha] at hready
                exact hready.1.2
        · simp at hx

private theorem sound_of_reachable {app : List Route} {others : Bool} {w : World}
    (h : Reachable app others w) : Sound w := by
  induction h with
  | start rows => exact ⟨by simp, by simp⟩
  | step x _ hx ih => exact sound_next ih hx
  | other rows _ _ hk ih =>
    refine ⟨fun q hmem hp => ?_, ih.2⟩
    obtain ⟨r, h1, h2⟩ := ih.1 q hmem hp
    obtain ⟨r', h3, ht, ho⟩ := hk _ _ h1
    exact ⟨r', h3, by rw [admits_congr ht ho]; exact h2⟩

/-- A route that turns other tenants away keeps tenants apart. -/
theorem isolates {app : List Route} {a : Route} (h : a.sameTenant = true) :
    Always app a sameTenant := by
  intro w hw e he ha
  have := ((sound_of_reachable hw).2 e he).1
  subst ha
  simp [Route.admits, h] at this
  simp [Records.sameTenant, this.1]

/-- A route that turns away everyone but the owner and the privileged keeps
ownership. -/
theorem guards {app : List Route} {a : Route} (h : a.ownerOnly = true) :
    Always app a byOwner := by
  intro w hw e he ha
  have := ((sound_of_reachable hw).2 e he).1
  subst ha
  simp [Route.admits, h] at this
  simpa [byOwner] using this.2

/-- Every state the route may write is the final state itself, or the route
refuses that final state with nothing in between its check and its write. -/
def Route.respects (a : Route) (final : List State) : Bool :=
  a.moves.all fun to => final.all fun s => to == s || (a.atomic && !a.takes s)

/-- Such a route never takes a record out of a final state, even if other
requests or other code change the record at the same time. -/
theorem settles {app : List Route} {a : Route} {final : List State} (h : a.respects final = true) :
    Always app a (keepsFinal final) := by
  intro w hw e he ha
  obtain ⟨_, hmove, htake⟩ := (sound_of_reachable hw).2 e he
  subst ha
  by_cases hf : e.before.state ∈ final
  · rcases hmove with hsame | hto
    · simp [keepsFinal, hsame]
    · simp only [Route.respects, List.all_eq_true] at h
      have := h _ hto _ hf
      simp at this
      rcases this with heq | ⟨hat, hno⟩
      · simp [keepsFinal, heq]
      · simp [htake hat] at hno
  · simp [keepsFinal, hf]

/-! ## How they break -/

def run (app : List Route) (w : World) : List Action → Option World
  | [] => some w
  | x :: xs =>
    match next app w x with
    | none => none
    | some w' => run app w' xs

/-- Plays the actions and looks for an event through `a` that breaks the law. -/
def replay (app : List Route) (rows : List Row) (actions : List Action) (a : Route) (law : Event → Bool) : Bool :=
  match run app ⟨rows, [], []⟩ actions with
  | none => false
  | some w => w.log.any fun e => e.via == a && !law e

private theorem reachable_run {app : List Route} {others : Bool} {w w' : World} {xs : List Action}
    (h : Reachable app others w) (hr : run app w xs = some w') : Reachable app others w' := by
  induction xs generalizing w with
  | nil => simp [run] at hr; exact hr ▸ h
  | cons x xs ih =>
    simp only [run] at hr
    split at hr
    · simp at hr
    · rename_i w'' hx
      exact ih (.step x h hx) hr

/-- One run that ends badly is enough. -/
theorem breaks {app : List Route} {a : Route} {law : Event → Bool} (rows : List Row) (actions : List Action)
    (h : replay app rows actions a law = true) : Breaks app a law := by
  simp only [replay] at h
  split at h
  · simp at h
  · rename_i w hw
    simp at h
    obtain ⟨e, he, hv, hl⟩ := h
    exact ⟨w, reachable_run (.start rows) hw, e, he, hv, hl⟩

/-- A request can get through route `a` at all. Without this, a law could hold
because nothing ever happens. -/
def Serves (app : List Route) (a : Route) : Prop :=
  ∃ w, Reachable app false w ∧ ∃ e ∈ w.log, e.via = a

theorem serves {app : List Route} {a : Route} (rows : List Row) (actions : List Action)
    (h : replay app rows actions a (fun _ => false) = true) : Serves app a := by
  obtain ⟨w, hw, e, he, hv, _⟩ := breaks rows actions h
  exact ⟨w, hw, e, he, hv⟩

/-- Breaking a law and keeping it exclude each other, so a generated file
cannot claim both. -/
theorem Breaks.not_always {app : List Route} {a : Route} {law : Event → Bool}
    (h : Breaks app a law) : ¬ Always app a law := by
  intro hall
  obtain ⟨w, hw, e, he, hv, hl⟩ := h
  have open_world : ∀ {w}, Reachable app false w → Reachable app true w := by
    intro w hw
    induction hw with
    | start rows => exact .start rows
    | step x _ hx ih => exact .step x ih hx
    | other rows ho => simp at ho
  simp [hall w (open_world hw) e he hv] at hl

end Pruv.Records
