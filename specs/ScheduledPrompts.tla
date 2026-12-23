---- MODULE ScheduledPrompts ----
EXTENDS Naturals, FiniteSets

CONSTANTS
    Schedules,
    Slots,
    EnforceSlotFence,
    EnforceOneShotFence,
    EnforcePausedFence,
    EnforceSkipBusyFence

KindOf(s) == IF s = "s_once" THEN "once" ELSE "recurring"

PolicyOf(s) == IF s = "s_rec" THEN "skip_if_busy" ELSE "queue"

Statuses == {"active", "paused", "completed"}
Outcomes == {"none", "dispatched", "skipped_busy", "failed", "manual"}

VARIABLES
    status,
    claimed_t1,
    claimed_t2,
    target_busy,
    once_dispatches,
    rec_dispatches,
    last_outcome,
    double_fire_detected,
    paused_auto_fire_detected,
    busy_dispatch_violation

vars == <<status, claimed_t1, claimed_t2, target_busy, once_dispatches, rec_dispatches, last_outcome, double_fire_detected, paused_auto_fire_detected, busy_dispatch_violation>>

SlotClaimed(s, slot) ==
    IF slot = "t1" THEN claimed_t1[s] ELSE claimed_t2[s]

Init ==
    /\ status = [s \in Schedules |-> "active"]
    /\ claimed_t1 = [s \in Schedules |-> FALSE]
    /\ claimed_t2 = [s \in Schedules |-> FALSE]
    /\ target_busy = [s \in Schedules |-> FALSE]
    /\ once_dispatches = 0
    /\ rec_dispatches = 0
    /\ last_outcome = [s \in Schedules |-> "none"]
    /\ double_fire_detected = FALSE
    /\ paused_auto_fire_detected = FALSE
    /\ busy_dispatch_violation = FALSE

PauseSchedule(s) ==
    /\ status[s] = "active"
    /\ status' = [status EXCEPT ![s] = "paused"]
    /\ UNCHANGED <<claimed_t1, claimed_t2, target_busy, once_dispatches, rec_dispatches, last_outcome, double_fire_detected, paused_auto_fire_detected, busy_dispatch_violation>>

ResumeSchedule(s) ==
    /\ status[s] = "paused"
    /\ status' = [status EXCEPT ![s] = "active"]
    /\ UNCHANGED <<claimed_t1, claimed_t2, target_busy, once_dispatches, rec_dispatches, last_outcome, double_fire_detected, paused_auto_fire_detected, busy_dispatch_violation>>

TargetStartWork(s) ==
    /\ ~target_busy[s]
    /\ target_busy' = [target_busy EXCEPT ![s] = TRUE]
    /\ UNCHANGED <<status, claimed_t1, claimed_t2, once_dispatches, rec_dispatches, last_outcome, double_fire_detected, paused_auto_fire_detected, busy_dispatch_violation>>

TargetFinishWork(s) ==
    /\ target_busy[s]
    /\ target_busy' = [target_busy EXCEPT ![s] = FALSE]
    /\ UNCHANGED <<status, claimed_t1, claimed_t2, once_dispatches, rec_dispatches, last_outcome, double_fire_detected, paused_auto_fire_detected, busy_dispatch_violation>>

DaemonRestart ==
    /\ target_busy' = [s \in Schedules |-> FALSE]
    /\ UNCHANGED <<status, claimed_t1, claimed_t2, once_dispatches, rec_dispatches, last_outcome, double_fire_detected, paused_auto_fire_detected, busy_dispatch_violation>>

TimerTickSkipBusy(s, slot) ==
    /\ status[s] = "active"
    /\ PolicyOf(s) = "skip_if_busy"
    /\ target_busy[s]
    /\ IF EnforceSlotFence THEN ~SlotClaimed(s, slot) ELSE TRUE
    /\ claimed_t1' = IF slot = "t1" THEN [claimed_t1 EXCEPT ![s] = TRUE] ELSE claimed_t1
    /\ claimed_t2' = IF slot = "t2" THEN [claimed_t2 EXCEPT ![s] = TRUE] ELSE claimed_t2
    /\ last_outcome' = [last_outcome EXCEPT ![s] = "skipped_busy"]
    /\ status' = IF KindOf(s) = "once" THEN [status EXCEPT ![s] = "completed"] ELSE status
    /\ double_fire_detected' = (double_fire_detected \/ SlotClaimed(s, slot))
    /\ UNCHANGED <<target_busy, once_dispatches, rec_dispatches, paused_auto_fire_detected, busy_dispatch_violation>>

TimerTickDispatch(s, slot) ==
    /\ once_dispatches < 3
    /\ rec_dispatches < 3
    /\ IF EnforcePausedFence THEN status[s] = "active" ELSE TRUE
    /\ IF EnforceSlotFence THEN ~SlotClaimed(s, slot) ELSE TRUE
    /\ IF EnforceSkipBusyFence THEN ~(PolicyOf(s) = "skip_if_busy" /\ target_busy[s]) ELSE TRUE
    /\ IF EnforceOneShotFence THEN (KindOf(s) = "once" => once_dispatches = 0) ELSE TRUE
    /\ claimed_t1' = IF slot = "t1" THEN [claimed_t1 EXCEPT ![s] = TRUE] ELSE claimed_t1
    /\ claimed_t2' = IF slot = "t2" THEN [claimed_t2 EXCEPT ![s] = TRUE] ELSE claimed_t2
    /\ once_dispatches' = IF KindOf(s) = "once" THEN once_dispatches + 1 ELSE once_dispatches
    /\ rec_dispatches' = IF KindOf(s) = "recurring" THEN rec_dispatches + 1 ELSE rec_dispatches
    /\ status' = IF KindOf(s) = "once" /\ EnforceOneShotFence THEN [status EXCEPT ![s] = "completed"] ELSE status
    /\ target_busy' = [target_busy EXCEPT ![s] = TRUE]
    /\ last_outcome' = [last_outcome EXCEPT ![s] = "dispatched"]
    /\ double_fire_detected' = (double_fire_detected \/ SlotClaimed(s, slot))
    /\ paused_auto_fire_detected' = (paused_auto_fire_detected \/ (status[s] # "active"))
    /\ busy_dispatch_violation' = (busy_dispatch_violation \/ (PolicyOf(s) = "skip_if_busy" /\ target_busy[s]))

Next ==
    \/ DaemonRestart
    \/ \E s \in Schedules :
        \/ PauseSchedule(s)
        \/ ResumeSchedule(s)
        \/ TargetStartWork(s)
        \/ TargetFinishWork(s)
    \/ \E s \in Schedules, slot \in Slots :
        \/ TimerTickSkipBusy(s, slot)
        \/ TimerTickDispatch(s, slot)
    \/ UNCHANGED vars

TypeInvariant ==
    /\ \A s \in Schedules : status[s] \in Statuses
    /\ \A s \in Schedules : claimed_t1[s] \in BOOLEAN
    /\ \A s \in Schedules : claimed_t2[s] \in BOOLEAN
    /\ \A s \in Schedules : target_busy[s] \in BOOLEAN
    /\ \A s \in Schedules : last_outcome[s] \in Outcomes

NoDoubleFireSameSlot == ~double_fire_detected

OneShotAtMostOnce ==
    /\ once_dispatches <= 1
    /\ (once_dispatches = 1 => status["s_once"] = "completed")

PausedNeverAutoFires == ~paused_auto_fire_detected

SkipIfBusyRespectsBusyTarget == ~busy_dispatch_violation

Safety ==
    /\ TypeInvariant
    /\ NoDoubleFireSameSlot
    /\ OneShotAtMostOnce
    /\ PausedNeverAutoFires
    /\ SkipIfBusyRespectsBusyTarget

Spec == Init /\ [][Next]_vars
====
