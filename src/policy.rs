leanfran::lean! {
    /// Backoff, failure classification, exit codes and command input rules.
    pub mod model;
    r#"
    /-! Reconnect backoff. -/

    def initialBackoffMs : UInt64 := 1000

    def clampBackoff (current : UInt64) : UInt64 :=
      if current < 1000 then 1000 else if 30000 < current then 30000 else current

    /-- The input is clamped before it is multiplied, so the product never wraps. -/
    def nextBackoffMs (current : UInt64) : UInt64 :=
      let grown := clampBackoff current * 3 / 2
      if 30000 < grown then 30000 else grown

    theorem clampBackoff_toNat (current : UInt64) :
        (clampBackoff current).toNat = max 1000 (min 30000 current.toNat) := by
      unfold clampBackoff
      split
      . next h => rw [UInt64.lt_iff_toNat_lt] at h; simp at h ⊢; omega
      . next h =>
        rw [UInt64.lt_iff_toNat_lt] at h
        split
        . next h' => rw [UInt64.lt_iff_toNat_lt] at h'; simp at h h' ⊢; omega
        . next h' => rw [UInt64.lt_iff_toNat_lt] at h'; simp at h h' ⊢; omega

    theorem nextBackoffMs_toNat (current : UInt64) :
        (nextBackoffMs current).toNat = min 30000 (max 1000 (min 30000 current.toNat) * 3 / 2) := by
      have hc := clampBackoff_toNat current
      have hg : (clampBackoff current * 3 / 2).toNat = max 1000 (min 30000 current.toNat) * 3 / 2 := by
        rw [UInt64.toNat_div, UInt64.toNat_mul, hc]
        simp
        omega
      unfold nextBackoffMs
      dsimp only
      split
      . next h => rw [UInt64.lt_iff_toNat_lt, hg] at h; simp at h ⊢; omega
      . next h => rw [UInt64.lt_iff_toNat_lt, hg] at h; rw [hg]; simp at h; omega

    theorem nextBackoffMs_bounds (current : UInt64) :
        1000 ≤ nextBackoffMs current ∧ nextBackoffMs current ≤ 30000 := by
      have h := nextBackoffMs_toNat current
      simp only [UInt64.le_iff_toNat_le]
      simp
      omega

    theorem nextBackoffMs_monotone (a b : UInt64) :
        if a ≤ b then nextBackoffMs a ≤ nextBackoffMs b else nextBackoffMs b ≤ nextBackoffMs a := by
      have ha := nextBackoffMs_toNat a
      have hb := nextBackoffMs_toNat b
      simp only [UInt64.le_iff_toNat_le]
      split <;> omega

    /-- Below the cap every wait is half as long again as the previous one, rounded down. -/
    theorem nextBackoffMs_grows_by_half (current : UInt64) (low : 1000 ≤ current) (high : current ≤ 20000) :
        2 * (nextBackoffMs current).toNat ≤ 3 * current.toNat
          ∧ 3 * current.toNat < 2 * (nextBackoffMs current).toNat + 2 := by
      have h := nextBackoffMs_toNat current
      rw [UInt64.le_iff_toNat_le] at low high
      simp at low high
      omega

    theorem nextBackoffMs_reaches_cap (current : UInt64) (h : 20000 ≤ current) :
        nextBackoffMs current = 30000 := by
      have hn := nextBackoffMs_toNat current
      rw [UInt64.le_iff_toNat_le] at h
      apply UInt64.toNat_inj.1
      simp at h ⊢
      omega

    theorem nextBackoffMs_from_floor (current : UInt64) (h : current ≤ 1000) :
        nextBackoffMs current = 1500 := by
      have hn := nextBackoffMs_toNat current
      rw [UInt64.le_iff_toNat_le] at h
      apply UInt64.toNat_inj.1
      simp at h ⊢
      omega

    /-! Failure classification and exit codes. -/

    inductive Recovery where
      | reissue | retry | permanent
      deriving DecidableEq, Repr

    def classifyHttp (status : UInt16) (canReissue reissued : Bool) : Recovery :=
      if status = 401 then
        if canReissue && !reissued then .reissue else .permanent
      else if status = 408 || status = 429 || (500 ≤ status && status ≤ 599) then .retry
      else .permanent

    inductive CauseKind where
      | fail | die | interrupt | other
      deriving DecidableEq, Repr

    def classifyExit (causes : List CauseKind) : Recovery :=
      if !causes.isEmpty && causes.all fun cause => cause = .interrupt then .retry else .permanent

    inductive Outcome where
      | success | usage | target | internal
      deriving DecidableEq, Repr

    def exitCode : Outcome → UInt8
      | .success => 0
      | .usage => 252
      | .target => 254
      | .internal => 255

    def maxEventsReached (limit : Option UInt64) (written : UInt64) : Bool :=
      match limit with
      | some limit => limit ≤ written
      | none => false

    /-! Command input rules. -/

    def frontendCommands : List String := [
      "runtime-request.respond", "thread.user-input.dismiss", "message.dispatch", "thread.create",
      "thread.stop", "run.interrupt", "subagent.stop", "thread.archive", "thread.unarchive",
      "thread.settle", "thread.unsettle", "thread.snooze", "thread.unsnooze", "thread.pin",
      "thread.unpin", "thread.visit", "thread.mark-unread", "thread.tag.set",
      "thread.metadata.update", "thread.model-selection.set", "thread.runtime-mode.set",
      "thread.interaction-mode.set", "provider.switch", "queued-run.start", "queued-run.reorder",
      "queued-run.cancel", "queued-run.edit", "queued-message.promote-to-steer", "queue.resume",
      "thread.fork", "checkpoint.rollback"]

    def isFrontendCommand (type : String) : Bool := frontendCommands.contains type

    inductive Decision where
      | accept | acceptForSession | acceptAlways | decline | cancel
      deriving DecidableEq, Repr

    def decisionWire : Decision → String
      | .accept => "accept"
      | .acceptForSession => "acceptForSession"
      | .acceptAlways => "acceptAlways"
      | .decline => "decline"
      | .cancel => "cancel"

    def parseDecision (text : String) : Option Decision :=
      if text = "accept" then some .accept
      else if text = "accept-for-session" || text = "acceptForSession" then some .acceptForSession
      else if text = "accept-always" || text = "acceptAlways" then some .acceptAlways
      else if text = "decline" then some .decline
      else if text = "cancel" then some .cancel
      else none

    theorem parseDecision_wire (decision : Decision) :
        parseDecision (decisionWire decision) = some decision := by
      cases decision <;> decide

    inductive ResponseProblem where
      | empty | decisionWithAnswers | feedbackWithoutDecline
      deriving DecidableEq, Repr

    def checkResponse (decision : Option Decision) (hasFeedback hasAnswers : Bool) :
        Option ResponseProblem :=
      if hasFeedback && decision ≠ some .decline then some .feedbackWithoutDecline
      else if decision.isSome && hasAnswers then some .decisionWithAnswers
      else if decision.isNone && !hasAnswers then some .empty
      else none
    "#
}
