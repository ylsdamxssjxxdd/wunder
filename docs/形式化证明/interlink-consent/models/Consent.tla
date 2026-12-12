---- MODULE Consent ----
VARIABLES admin, user, connected
vars == <<admin, user, connected>>
Init == admin = TRUE /\ user = TRUE /\ connected = TRUE
UserOff == user /\ user' = FALSE /\ connected' = FALSE /\ UNCHANGED admin
UserOn == ~connected /\ user' = TRUE /\ connected' = TRUE /\ UNCHANGED admin
AdminOff == admin /\ admin' = FALSE /\ connected' = FALSE /\ UNCHANGED user
AdminOn == ~connected /\ admin' = TRUE /\ connected' = TRUE /\ UNCHANGED user
Next == UserOff \/ UserOn \/ AdminOff \/ AdminOn
Spec == Init /\ [][Next]_vars
TypeOK == /\ admin \in BOOLEAN /\ user \in BOOLEAN /\ connected \in BOOLEAN
AdminVeto == connected => admin
UserVeto == connected => user
====
