---- MODULE WorkerLifecycle ----
EXTENDS Naturals, FiniteSets

CONSTANTS
    Workers,
    EnforceHumanMerge,
    EnforceRevocationFence

VARIABLES
    state,
    worktree_held,
    merged_by,
    spawned_by,
    cap_revoked,
    op_revoked,
    stale_commit

vars == <<state, worktree_held, merged_by, spawned_by, cap_revoked, op_revoked, stale_commit>>

States == {"idle", "queued", "running", "needs_human", "ready_for_review", "merged", "aborted", "failed"}
Terminal == {"merged", "aborted", "failed"}

Init ==
    /\ state = [w \in Workers |-> "idle"]
    /\ worktree_held = [w \in Workers |-> FALSE]
    /\ merged_by = [w \in Workers |-> "none"]
    /\ spawned_by = [w \in Workers |-> "none"]
    /\ cap_revoked = FALSE
    /\ op_revoked = FALSE
    /\ stale_commit = FALSE

RevokeCaptain ==
    /\ ~cap_revoked
    /\ cap_revoked' = TRUE
    /\ UNCHANGED <<state, worktree_held, merged_by, spawned_by, op_revoked, stale_commit>>

RevokeOperator ==
    /\ ~op_revoked
    /\ op_revoked' = TRUE
    /\ UNCHANGED <<state, worktree_held, merged_by, spawned_by, cap_revoked, stale_commit>>

CaptainSpawn(w) ==
    /\ state[w] = "idle"
    /\ IF EnforceRevocationFence THEN ~cap_revoked ELSE TRUE
    /\ state' = [state EXCEPT ![w] = "queued"]
    /\ worktree_held' = [worktree_held EXCEPT ![w] = TRUE]
    /\ spawned_by' = [spawned_by EXCEPT ![w] = "captain"]
    /\ stale_commit' = (stale_commit \/ cap_revoked)
    /\ UNCHANGED <<merged_by, cap_revoked, op_revoked>>

StartWorker(w) ==
    /\ state[w] = "queued"
    /\ state' = [state EXCEPT ![w] = "running"]
    /\ UNCHANGED <<worktree_held, merged_by, spawned_by, cap_revoked, op_revoked, stale_commit>>

WorkerAskHuman(w) ==
    /\ state[w] = "running"
    /\ state' = [state EXCEPT ![w] = "needs_human"]
    /\ UNCHANGED <<worktree_held, merged_by, spawned_by, cap_revoked, op_revoked, stale_commit>>

OperatorReplyAndResume(w) ==
    /\ state[w] = "needs_human"
    /\ ~op_revoked
    /\ state' = [state EXCEPT ![w] = "running"]
    /\ UNCHANGED <<worktree_held, merged_by, spawned_by, cap_revoked, op_revoked, stale_commit>>

FinishWork(w) ==
    /\ state[w] = "running"
    /\ state' = [state EXCEPT ![w] = "ready_for_review"]
    /\ UNCHANGED <<worktree_held, merged_by, spawned_by, cap_revoked, op_revoked, stale_commit>>

SteerWorker(w) ==
    /\ state[w] \in {"needs_human", "ready_for_review"}
    /\ IF EnforceRevocationFence THEN ~cap_revoked ELSE TRUE
    /\ state' = [state EXCEPT ![w] = "running"]
    /\ stale_commit' = (stale_commit \/ cap_revoked)
    /\ UNCHANGED <<worktree_held, merged_by, spawned_by, cap_revoked, op_revoked>>

OperatorMerge(w) ==
    /\ state[w] = "ready_for_review"
    /\ ~op_revoked
    /\ state' = [state EXCEPT ![w] = "merged"]
    /\ worktree_held' = [worktree_held EXCEPT ![w] = FALSE]
    /\ merged_by' = [merged_by EXCEPT ![w] = "operator"]
    /\ UNCHANGED <<spawned_by, cap_revoked, op_revoked, stale_commit>>

CaptainAttemptMerge(w) ==
    /\ ~EnforceHumanMerge
    /\ state[w] = "ready_for_review"
    /\ ~cap_revoked
    /\ state' = [state EXCEPT ![w] = "merged"]
    /\ worktree_held' = [worktree_held EXCEPT ![w] = FALSE]
    /\ merged_by' = [merged_by EXCEPT ![w] = "captain"]
    /\ UNCHANGED <<spawned_by, cap_revoked, op_revoked, stale_commit>>

AbortWorker(w) ==
    /\ state[w] \in {"queued", "running", "needs_human", "ready_for_review"}
    /\ ~op_revoked
    /\ state' = [state EXCEPT ![w] = "aborted"]
    /\ worktree_held' = [worktree_held EXCEPT ![w] = FALSE]
    /\ UNCHANGED <<merged_by, spawned_by, cap_revoked, op_revoked, stale_commit>>

Next ==
    \/ RevokeCaptain
    \/ RevokeOperator
    \/ \E w \in Workers :
        \/ CaptainSpawn(w)
        \/ StartWorker(w)
        \/ WorkerAskHuman(w)
        \/ OperatorReplyAndResume(w)
        \/ FinishWork(w)
        \/ SteerWorker(w)
        \/ OperatorMerge(w)
        \/ CaptainAttemptMerge(w)
        \/ AbortWorker(w)
    \/ UNCHANGED vars

TypeInvariant ==
    /\ \A w \in Workers : state[w] \in States
    /\ \A w \in Workers : worktree_held[w] \in BOOLEAN

HumanOnlyMerge ==
    \A w \in Workers : state[w] = "merged" => merged_by[w] = "operator"

NoWorkerForkBomb ==
    \A w \in Workers : spawned_by[w] # "worker"

WorktreeSlotClean ==
    \A w \in Workers :
        /\ (state[w] \in Terminal => ~worktree_held[w])
        /\ (state[w] = "idle" => ~worktree_held[w])
        /\ (state[w] \in {"queued", "running", "needs_human", "ready_for_review"} => worktree_held[w])

NoStaleTokenCommit == ~stale_commit

Safety ==
    /\ TypeInvariant
    /\ HumanOnlyMerge
    /\ NoWorkerForkBomb
    /\ WorktreeSlotClean
    /\ NoStaleTokenCommit

Spec == Init /\ [][Next]_vars
====
