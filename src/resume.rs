leanfran::lean! {
    /// The resume cursor and the stream state machine.
    pub mod model;
    r#"
    structure Cursor where
      current : Option UInt64
      flushed : Option UInt64
      deriving DecidableEq, Repr

    inductive Frame where
      | normalSnapshot (sequence : UInt64)
      | enrichmentSnapshot (sequence : UInt64)
      | event (sequence : UInt64)
      | synchronized
      deriving DecidableEq, Repr

    inductive Action where
      | reset | enrichment | emit | skip | synchronized
      deriving DecidableEq, Repr

    def start (afterSequence : Option UInt64) : Cursor := ⟨afterSequence, afterSequence⟩

    def isNew (current : Option UInt64) (sequence : UInt64) : Bool :=
      match current with
      | none => true
      | some last => decide (last < sequence)

    def receive (cursor : Cursor) (frame : Frame) : Cursor × Action :=
      match frame with
      | .normalSnapshot sequence => ({ cursor with current := some sequence }, .reset)
      | .enrichmentSnapshot _ => (cursor, .enrichment)
      | .event sequence =>
        if isNew cursor.current sequence then ({ cursor with current := some sequence }, .emit)
        else (cursor, .skip)
      | .synchronized => (cursor, .synchronized)

    def flush (cursor : Cursor) : Cursor := { cursor with flushed := cursor.current }

    def resumeAfter (cursor : Cursor) : Option UInt64 := cursor.flushed

    def reconnect (cursor : Cursor) : Cursor := start (resumeAfter cursor)

    def receiveAll (cursor : Cursor) : List Frame → Cursor
      | [] => cursor
      | frame :: rest => receiveAll (receive cursor frame).1 rest

    def emitted (cursor : Cursor) : List Frame → List UInt64
      | [] => []
      | .event sequence :: rest =>
        match receive cursor (.event sequence) with
        | (next, .emit) => sequence :: emitted next rest
        | (next, _) => emitted next rest
      | frame :: rest => emitted (receive cursor frame).1 rest

    def Frame.isNormalSnapshot : Frame → Bool
      | .normalSnapshot _ => true
      | _ => false

    theorem snapshot_replaces_cursor (cursor : Cursor) (sequence : UInt64) :
        receive cursor (.normalSnapshot sequence) = (⟨some sequence, cursor.flushed⟩, .reset)
          ∧ resumeAfter (flush (receive cursor (.normalSnapshot sequence)).1) = some sequence :=
      ⟨rfl, rfl⟩

    theorem event_after_snapshot (cursor : Cursor) (snapshot sequence : UInt64) :
        (receive (receive cursor (.normalSnapshot snapshot)).1 (.event sequence)).2
          = if snapshot < sequence then .emit else .skip := by
      by_cases h : snapshot < sequence <;> simp [receive, isNew, h]

    theorem first_event_accepted (flushed : Option UInt64) (sequence : UInt64) :
        receive ⟨none, flushed⟩ (.event sequence) = (⟨some sequence, flushed⟩, .emit) := rfl

    theorem enrichment_keeps_cursor (cursor : Cursor) (sequence : UInt64) :
        receive cursor (.enrichmentSnapshot sequence) = (cursor, .enrichment) := rfl

    theorem synchronized_keeps_cursor (cursor : Cursor) :
        receive cursor .synchronized = (cursor, .synchronized) := rfl

    theorem duplicate_skipped (cursor : Cursor) (sequence : UInt64) :
        receive (receive cursor (.event sequence)).1 (.event sequence)
          = ((receive cursor (.event sequence)).1, .skip) := by
      by_cases h : isNew cursor.current sequence = true
      . have hr : receive cursor (.event sequence) = (⟨some sequence, cursor.flushed⟩, .emit) := by
          simp only [receive, h, ite_true]
        have hn : isNew (some sequence) sequence = false := by simp [isNew]
        rw [hr]
        simp only [receive, hn, Bool.false_eq_true, ite_false]
      . have hr : receive cursor (.event sequence) = (cursor, .skip) := by
          simp only [receive, h, Bool.false_eq_true, ite_false]
        rw [hr, hr]

    theorem receive_keeps_flushed (cursor : Cursor) (frame : Frame) :
        resumeAfter (receive cursor frame).1 = resumeAfter cursor := by
      cases frame <;> simp only [receive, resumeAfter]
      split <;> rfl

    theorem unflushed_never_resumed (cursor : Cursor) (frames : List Frame) :
        reconnect (receiveAll cursor frames) = reconnect cursor := by
      induction frames generalizing cursor with
      | nil => rfl
      | cons frame rest ih =>
        rw [receiveAll, ih]
        simp only [reconnect, receive_keeps_flushed]

    theorem flush_commits (cursor : Cursor) :
        flush cursor = ⟨cursor.current, cursor.current⟩ := rfl

    theorem reconnect_replays_unflushed (cursor : Cursor) (sequence : UInt64) :
        receive (reconnect (receive cursor (.event sequence)).1) (.event sequence)
          = receive (reconnect cursor) (.event sequence) := by
      simp only [reconnect, receive_keeps_flushed]

    theorem start_resumes (afterSequence : Option UInt64) :
        resumeAfter (start afterSequence) = afterSequence ∧ (start afterSequence).current = afterSequence :=
      ⟨rfl, rfl⟩

    theorem emitted_above (frames : List Frame) (cursor : Cursor) (last : UInt64)
        (hc : cursor.current = some last) :
        ∀ s ∈ emitted cursor (frames.filter fun f => !f.isNormalSnapshot), last < s := by
      induction frames generalizing cursor last with
      | nil => simp [emitted]
      | cons frame rest ih =>
        cases frame with
        | normalSnapshot n => simpa [Frame.isNormalSnapshot] using ih cursor last hc
        | enrichmentSnapshot n => simpa [Frame.isNormalSnapshot, emitted, receive] using ih cursor last hc
        | synchronized => simpa [Frame.isNormalSnapshot, emitted, receive] using ih cursor last hc
        | event n =>
          have hf : (Frame.event n :: rest).filter (fun f => !f.isNormalSnapshot)
              = .event n :: rest.filter fun f => !f.isNormalSnapshot := rfl
          rw [hf]
          intro s hs
          by_cases h : last < n
          . simp only [emitted, receive, isNew, hc, h, decide_true, ite_true, List.mem_cons] at hs
            rcases hs with rfl | hs
            . exact h
            . exact UInt64.lt_trans h (ih ⟨some n, cursor.flushed⟩ n rfl s hs)
          . simp only [emitted, receive, isNew, hc, h, decide_false, Bool.false_eq_true, ite_false] at hs
            exact ih cursor last hc s hs

    theorem emitted_strictly_increasing (cursor : Cursor) (frames : List Frame) :
        (emitted cursor (frames.filter fun f => !f.isNormalSnapshot)).Pairwise fun a b => a < b := by
      induction frames generalizing cursor with
      | nil => simp [emitted]
      | cons frame rest ih =>
        cases frame with
        | normalSnapshot n => simpa [Frame.isNormalSnapshot] using ih cursor
        | enrichmentSnapshot n => simpa [Frame.isNormalSnapshot, emitted, receive] using ih cursor
        | synchronized => simpa [Frame.isNormalSnapshot, emitted, receive] using ih cursor
        | event n =>
          by_cases h : isNew cursor.current n = true
          . simp only [Frame.isNormalSnapshot, List.filter_cons, Bool.not_false, ite_true, emitted, receive, h]
            exact List.pairwise_cons.2 ⟨emitted_above rest ⟨some n, cursor.flushed⟩ n rfl, ih _⟩
          . simp only [Frame.isNormalSnapshot, List.filter_cons, Bool.not_false, ite_true, emitted, receive, h]
            exact ih _
    "#
}
