---- MODULE ScopedChatTree ----
EXTENDS Naturals, FiniteSets

CONSTANTS
    EnforceAdjacency

Nodes == {"cap", "w1", "w2", "w1a", "w1b", "w1a_deep"}

ParentOf(n) ==
    IF n = "w1" \/ n = "w2" THEN "cap"
    ELSE IF n = "w1a" \/ n = "w1b" THEN "w1"
    ELSE IF n = "w1a_deep" THEN "w1a"
    ELSE "root"

IsAdjacent(a, b) ==
    /\ a # b
    /\ \/ ParentOf(a) = b
       \/ ParentOf(b) = a
       \/ (a # "cap" /\ b # "cap" /\ ParentOf(a) = ParentOf(b))

VARIABLES
    last_src,
    last_dst,
    captain_inbox_senders,
    leak_detected

vars == <<last_src, last_dst, captain_inbox_senders, leak_detected>>

Init ==
    /\ last_src = "none"
    /\ last_dst = "none"
    /\ captain_inbox_senders = {}
    /\ leak_detected = FALSE

SendNodeChat(src, dst) ==
    /\ src \in Nodes
    /\ dst \in Nodes
    /\ src # dst
    /\ IF EnforceAdjacency THEN IsAdjacent(src, dst) ELSE TRUE
    /\ last_src' = src
    /\ last_dst' = dst
    /\ captain_inbox_senders' =
        IF dst = "cap" THEN captain_inbox_senders \cup {src} ELSE captain_inbox_senders
    /\ leak_detected' = (leak_detected \/ ~IsAdjacent(src, dst))

Next ==
    \/ \E a \in Nodes, b \in Nodes : SendNodeChat(a, b)
    \/ UNCHANGED vars

NoSkipLevelLeakage ==
    /\ ~leak_detected
    /\ \A s \in captain_inbox_senders : ParentOf(s) = "cap"

Spec == Init /\ [][Next]_vars
====
