leanfran::lean! {
    /// The `Key=Value,Key2=Value2` shorthand syntax.
    pub mod model;
    r#"
    structure Entry where
      key : String
      value : String
      deriving DecidableEq, Repr

    def isSpecial (c : Char) : Bool := c = ',' || c = '=' || c = '\\'

    def escapeChar (c : Char) : List Char := if isSpecial c then ['\\', c] else [c]

    def escape (text : List Char) : List Char := text.flatMap escapeChar

    def renderEntry (entry : Entry) : List Char :=
      escape entry.key.toList ++ '=' :: escape entry.value.toList

    def renderShorthand (entries : List Entry) : String :=
      match entries with
      | [] => ""
      | first :: rest =>
        String.ofList (renderEntry first ++ rest.flatMap fun entry => ',' :: renderEntry entry)

    /-- `done` and `buffer` are reversed; `key` is set while a value is read. -/
    structure State where
      done : List Entry
      key : Option String
      buffer : List Char
      escaped : Bool
      deriving DecidableEq, Repr

    def step (state : State) (c : Char) : Option State :=
      if state.escaped then
        if isSpecial c then some { state with buffer := c :: state.buffer, escaped := false } else none
      else if c = '\\' then some { state with escaped := true }
      else
        match state.key with
        | none =>
          if c = '=' then
            if state.buffer.isEmpty then none
            else some { state with key := some (String.ofList state.buffer.reverse), buffer := [] }
          else if c = ',' then none
          else some { state with buffer := c :: state.buffer }
        | some key =>
          if c = ',' then
            some ⟨⟨key, String.ofList state.buffer.reverse⟩ :: state.done, none, [], false⟩
          else if c = '=' then none
          else some { state with buffer := c :: state.buffer }

    def run (state : State) : List Char → Option State
      | [] => some state
      | c :: rest =>
        match step state c with
        | some next => run next rest
        | none => none

    def finish (state : State) : Option (List Entry) :=
      if state.escaped then none
      else
        match state.key with
        | some key => some ((⟨key, String.ofList state.buffer.reverse⟩ :: state.done).reverse)
        | none => none

    def parseShorthand (text : String) : Option (List Entry) :=
      if text.isEmpty then some []
      else
        match run ⟨[], none, [], false⟩ text.toList with
        | some state => finish state
        | none => none

    theorem run_append (state : State) (xs ys : List Char) :
        run state (xs ++ ys) = (run state xs).bind fun next => run next ys := by
      induction xs generalizing state with
      | nil => rfl
      | cons c cs ih =>
        simp only [List.cons_append, run]
        cases step state c with
        | none => rfl
        | some next => exact ih next

    theorem run_escape (text : List Char) (done : List Entry) (key : Option String) (buffer : List Char) :
        run ⟨done, key, buffer, false⟩ (escape text) = some ⟨done, key, text.reverse ++ buffer, false⟩ := by
      induction text generalizing buffer with
      | nil => rfl
      | cons c cs ih =>
        have h : run ⟨done, key, buffer, false⟩ (escapeChar c) = some ⟨done, key, c :: buffer, false⟩ := by
          unfold escapeChar
          by_cases hc : isSpecial c = true
          . simp [hc, run, step]
          . have hs := hc
            simp [isSpecial] at hs
            cases key <;> simp [hc, run, step, hs]
        rw [show escape (c :: cs) = escapeChar c ++ escape cs from rfl, run_append, h]
        simpa using ih (c :: buffer)

    theorem run_entry (entry : Entry) (hk : entry.key ≠ "") (done : List Entry) :
        run ⟨done, none, [], false⟩ (renderEntry entry)
          = some ⟨done, some entry.key, entry.value.toList.reverse, false⟩ := by
      have hne : entry.key.toList ≠ [] := by simpa using hk
      rw [renderEntry, run_append, run_escape]
      simp only [Option.bind_some, run, step, List.append_nil]
      simp [hne, run_escape]

    theorem run_rest (rest : List Entry) (h : ∀ e ∈ rest, e.key ≠ "") (done : List Entry) (last : Entry) :
        ∃ state, run ⟨done, some last.key, last.value.toList.reverse, false⟩
            (rest.flatMap fun entry => ',' :: renderEntry entry) = some state
          ∧ finish state = some (done.reverse ++ last :: rest) := by
      induction rest generalizing done last with
      | nil => exact ⟨_, rfl, by simp [finish]⟩
      | cons entry rest ih =>
        obtain ⟨state, hr, hf⟩ := ih (fun e he => h e (by simp [he])) (last :: done) entry
        refine ⟨state, ?_, by simpa using hf⟩
        rw [List.flatMap_cons, List.cons_append, run]
        simp only [step]
        simp only [Bool.false_eq_true, ite_false, Char.reduceEq, ite_true]
        rw [run_append]
        simp [run_entry entry (h entry (by simp)), hr]

    theorem parse_render (entries : List Entry) (h : ∀ e ∈ entries, e.key ≠ "") :
        parseShorthand (renderShorthand entries) = some entries := by
      cases entries with
      | nil => rfl
      | cons first rest =>
        obtain ⟨state, hr, hf⟩ := run_rest rest (fun e he => h e (by simp [he])) [] first
        have hne : renderEntry first ≠ [] := by simp [renderEntry]
        simp [parseShorthand, renderShorthand, hne, run_append, run_entry first (h first (by simp)), hr, hf]

    def consumed (state : State) : List Char :=
      (state.done.reverse.flatMap fun entry => renderEntry entry ++ [','])
        ++ (match state.key with
            | none => []
            | some key => escape key.toList ++ ['='])
        ++ escape state.buffer.reverse
        ++ (if state.escaped then ['\\'] else [])

    theorem step_consumed (state next : State) (c : Char) (h : step state c = some next) :
        consumed next = consumed state ++ [c] := by
      obtain ⟨done, key, buffer, escaped⟩ := state
      cases escaped with
      | true =>
        by_cases hc : isSpecial c = true
        . simp only [step, hc, ite_true, Option.some.injEq] at h
          subst h
          simp [consumed, escape, escapeChar, hc]
        . simp [step, hc] at h
      | false =>
        by_cases hb : c = '\\'
        . simp [step, hb] at h
          subst h
          simp [consumed, hb]
        . by_cases he : c = '='
          . cases key with
            | none =>
              by_cases hn : buffer = []
              . simp [step, he, hn] at h
              . simp [step, he, hn] at h
                subst h
                simp [consumed, he, escape]
            | some key => simp [step, he] at h
          . by_cases hm : c = ','
            . cases key with
              | none => simp [step, hm] at h
              | some key =>
                simp [step, hm] at h
                subst h
                simp [consumed, hm, renderEntry, escape]
            . have hs : isSpecial c = false := by simp [isSpecial, hb, he, hm]
              cases key <;>
                . simp [step, hb, he, hm] at h
                  subst h
                  simp [consumed, escape, escapeChar, hs]

    theorem run_consumed (text : List Char) (state last : State) (h : run state text = some last) :
        consumed last = consumed state ++ text := by
      induction text generalizing state with
      | nil => simp [run] at h; simp [h]
      | cons c cs ih =>
        rw [run] at h
        split at h
        . next next hs => rw [ih next h, step_consumed state next c hs]; simp
        . simp at h

    theorem render_reversed (done : List Entry) (last : Entry) :
        (done.reverse.flatMap fun entry => renderEntry entry ++ [',']) ++ renderEntry last
          = (renderShorthand (last :: done).reverse).toList := by
      have shift (xs : List Entry) (last : Entry) :
          (xs.flatMap fun entry => renderEntry entry ++ [',']) ++ renderEntry last
            = (renderShorthand (xs ++ [last])).toList := by
        cases xs with
        | nil => simp [renderShorthand]
        | cons first rest =>
          simp only [renderShorthand, List.cons_append, String.toList_ofList]
          induction rest generalizing first with
          | nil => simp
          | cons second rest ih => simpa using ih second
      simpa using shift done.reverse last

    /-- Parsing accepts exactly the canonical text of what it returns. -/
    theorem render_parse (text : String) (entries : List Entry) (h : parseShorthand text = some entries) :
        renderShorthand entries = text := by
      unfold parseShorthand at h
      split at h
      . next he => simp at h he; subst h; simp [he, renderShorthand]
      . split at h
        . next state hr =>
          obtain ⟨done, key, buffer, escaped⟩ := state
          have hc := run_consumed _ _ _ hr
          cases escaped with
          | true => simp [finish] at h
          | false =>
            cases key with
            | none => simp [finish] at h
            | some key =>
              simp only [finish, Bool.false_eq_true, ite_false, Option.some.injEq] at h
              subst h
              apply String.toList_inj.1
              rw [← render_reversed]
              simpa [consumed, renderEntry, escape] using hc
        . simp at h

    def keyed (state : State) : Prop :=
      (∀ e ∈ state.done, e.key ≠ "") ∧ state.key ≠ some ""

    theorem step_keyed (state next : State) (c : Char) (hk : keyed state)
        (h : step state c = some next) : keyed next := by
      obtain ⟨done, key, buffer, escaped⟩ := state
      obtain ⟨hd, hn⟩ := hk
      unfold step at h
      split at h
      . split at h
        . simp at h; subst h; exact ⟨hd, hn⟩
        . simp at h
      . split at h
        . simp at h; subst h; exact ⟨hd, hn⟩
        . split at h
          . next hkey =>
            simp only at hkey
            split at h
            . split at h
              . simp at h
              . next hb =>
                simp at h hb
                subst h
                refine ⟨hd, ?_⟩
                simpa using hb
            . split at h
              . simp at h
              . simp at h; subst h; exact ⟨hd, hn⟩
          . next key hkey =>
            simp only at hkey
            split at h
            . simp at h
              subst h
              refine ⟨?_, by simp⟩
              intro e he
              simp at he
              rcases he with rfl | he
              . simpa [hkey] using hn
              . exact hd e he
            . split at h
              . simp at h
              . simp at h; subst h; exact ⟨hd, hn⟩

    theorem run_keyed (text : List Char) (state last : State) (hk : keyed state)
        (h : run state text = some last) : keyed last := by
      induction text generalizing state with
      | nil => simp [run] at h; exact h ▸ hk
      | cons c cs ih =>
        rw [run] at h
        split at h
        . next next hs => exact ih next (step_keyed state next c hk hs) h
        . simp at h

    theorem parse_keys (text : String) (entries : List Entry) (h : parseShorthand text = some entries) :
        ∀ e ∈ entries, e.key ≠ "" := by
      unfold parseShorthand at h
      split at h
      . simp at h; subst h; simp
      . split at h
        . next state hr =>
          have hk := run_keyed _ _ _ (by simp [keyed]) hr
          unfold finish at h
          split at h
          . simp at h
          . split at h
            . next key hkey =>
              simp at h
              subst h
              intro e he
              simp at he
              rcases he with he | rfl
              . exact hk.1 e he
              . intro hn; exact hk.2 (by simpa [hkey] using hn)
            . simp at h
        . simp at h

    /-- A text is rejected exactly when no entries with nonempty keys render to it. -/
    theorem parse_none_iff (text : String) :
        parseShorthand text = none
          ↔ ¬ ∃ entries, (∀ e ∈ entries, e.key ≠ "") ∧ renderShorthand entries = text := by
      constructor
      . rintro h ⟨entries, hk, rfl⟩
        simp [parse_render entries hk] at h
      . intro h
        cases hp : parseShorthand text with
        | none => rfl
        | some entries => exact absurd ⟨entries, parse_keys text entries hp, render_parse text entries hp⟩ h

    def hasKey (entry : Entry) : Bool := !entry.key.isEmpty

    /-- `parse_render` without a premise. -/
    theorem parse_render_keyed (entries : List Entry) :
        parseShorthand (renderShorthand (entries.filter hasKey)) = some (entries.filter hasKey) :=
      parse_render _ fun e he => by simpa [hasKey] using (List.mem_filter.1 he).2

    /-- `render_parse` and `parse_keys` as one check of a single text. -/
    theorem parse_canonical (text : String) :
        (match parseShorthand text with
          | some entries => renderShorthand entries = text ∧ entries.all hasKey = true
          | none => True) := by
      cases h : parseShorthand text with
      | none => trivial
      | some entries =>
        refine ⟨render_parse text entries h, ?_⟩
        simpa [hasKey] using parse_keys text entries h
    "#
}
