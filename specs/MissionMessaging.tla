---- MODULE MissionMessaging ----
EXTENDS Naturals, FiniteSets

CONSTANTS
    Missions,
    MaxHops,
    EnforceLoopFence

VARIABLES
    mission_status,
    visited,
    current_mission,
    hop_depth,
    loop_or_overflow

vars == <<mission_status, visited, current_mission, hop_depth, loop_or_overflow>>

Init ==
    /\ mission_status = [m \in Missions |-> "active"]
    /\ visited = {}
    /\ current_mission = "none"
    /\ hop_depth = 0
    /\ loop_or_overflow = FALSE

ArchiveMission(m) ==
    /\ mission_status[m] = "active"
    /\ mission_status' = [mission_status EXCEPT ![m] = "archived"]
    /\ UNCHANGED <<visited, current_mission, hop_depth, loop_or_overflow>>

ExternalAgentSend(target) ==
    /\ current_mission = "none"
    /\ mission_status[target] = "active"
    /\ current_mission' = target
    /\ visited' = {target}
    /\ hop_depth' = 0
    /\ UNCHANGED <<mission_status, loop_or_overflow>>

CaptainForward(target) ==
    /\ current_mission # "none"
    /\ mission_status[target] = "active"
    /\ IF EnforceLoopFence
       THEN /\ target \notin visited
            /\ hop_depth + 1 <= MaxHops
       ELSE /\ hop_depth < MaxHops + 2
    /\ loop_or_overflow' = (loop_or_overflow \/ (target \in visited) \/ (hop_depth + 1 > MaxHops))
    /\ visited' = visited \cup {target}
    /\ current_mission' = target
    /\ hop_depth' = hop_depth + 1
    /\ UNCHANGED <<mission_status>>

Next ==
    \/ \E m \in Missions :
        \/ ArchiveMission(m)
        \/ ExternalAgentSend(m)
        \/ CaptainForward(m)
    \/ UNCHANGED vars

Safety ==
    /\ hop_depth <= MaxHops
    /\ ~loop_or_overflow

Spec == Init /\ [][Next]_vars
====
