---- MODULE HubAdmission ----
\* The story. A hub (`defradb hub`) carries topic messages between the
\* nodes that hold a session with it, and with the relay role it also
\* forwards packets between two of them. Some nodes are its members; the
\* others are not. Nodes dial the hub, subscribe, publish and ask the relay
\* to reach another node, in any order. A node may also open a stream
\* carrier to the relay role.
\*
\* What must never happen: a closed hub lets a node it does not list hold a
\* session or a carrier, hear a topic message, have its own message carried,
\* or be reached or relayed through it. What must happen: a member that
\* dials, subscribes and waits hears what another member publishes.
\*
\* Rust owners: crates/database/pinc/src/hub_members.rs (HubMembers, the
\* answer both hooks give) and crates/database/pinc/src/hub.rs (spawn_hub,
\* which installs it as the endpoint's access hook and the relay role's
\* access hook). pinc asks the endpoint hook for each session and for the
\* origin of each topic message, and the relay hook for each carrier.
EXTENDS Naturals, FiniteSets

\* Open: the hub runs with --open. Members: the peer ids it lists.
\* SessionCheck and CarrierCheck are the two guards; a RED config turns one off.
CONSTANT Open, Members, SessionCheck, CarrierCheck

\* Three nodes: members and the rest, as a config's Members picks.
Nodes == {"n1", "n2", "n3"}

\* The one answer of HubMembers: every node when open, else the listed ones.
Admits(n) == Open \/ n \in Members

\* sessions: the nodes holding a hub session. carriers: the nodes holding a
\* relay carrier. subs: the subscribed nodes. heard: <<from, to>> pairs of a
\* message `from` published that reached `to`. relayed: <<from, to>> pairs
\* the relay forwarded packets between.
VARIABLES sessions, carriers, subs, heard, relayed
vars == <<sessions, carriers, subs, heard, relayed>>

\* Nothing has happened yet.
Init == /\ sessions = {} /\ carriers = {} /\ subs = {}
        /\ heard = {} /\ relayed = {}

\* A node dials the hub. The endpoint asks the hook; with the check, a
\* refused session is closed before anything of it reaches the hub.
Dial(n) == /\ n \notin sessions
           /\ (SessionCheck => Admits(n))
           /\ sessions' = sessions \cup {n}
           /\ UNCHANGED <<carriers, subs, heard, relayed>>

\* A node opens a stream carrier to the relay role, which asks its hook.
OpenCarrier(n) == /\ n \notin carriers
                  /\ (CarrierCheck => Admits(n))
                  /\ carriers' = carriers \cup {n}
                  /\ UNCHANGED <<sessions, subs, heard, relayed>>

\* Only a node with a session can subscribe: it talks to the hub over it.
Subscribe(n) == /\ n \in sessions /\ n \notin subs
                /\ subs' = subs \cup {n}
                /\ UNCHANGED <<sessions, carriers, heard, relayed>>

\* A node with a session publishes, as often as it likes; the hub hands the
\* message to every other subscriber holding a session. pinc asks the same
\* hook about the origin, which gives the session's answer again. Only a
\* publish that reaches someone new is a step worth recording.
Publish(n) == /\ n \in sessions
              /\ (SessionCheck => Admits(n))
              /\ heard' = heard \cup {<<n, m>> : m \in (subs \cap sessions) \ {n}}
              /\ heard' # heard
              /\ UNCHANGED <<sessions, carriers, subs, relayed>>

\* Two nodes each holding a session or a carrier are relayed between.
Relay(a, b) == /\ a # b
               /\ a \in sessions \cup carriers
               /\ b \in sessions \cup carriers
               /\ <<a, b>> \notin relayed
               /\ relayed' = relayed \cup {<<a, b>>}
               /\ UNCHANGED <<sessions, carriers, subs, heard>>

\* Any node may act at any time.
Next == \E n \in Nodes : \/ Dial(n) \/ OpenCarrier(n) \/ Subscribe(n) \/ Publish(n)
                        \/ \E m \in Nodes : Relay(n, m)

\* Members keep trying: an enabled dial, subscribe or publish of a member
\* eventually happens.
Fair == \A n \in Members : WF_vars(Dial(n)) /\ WF_vars(Subscribe(n)) /\ WF_vars(Publish(n))

Spec == Init /\ [][Next]_vars /\ Fair

\* The sets name only the three nodes.
TypeOK == /\ sessions \subseteq Nodes /\ carriers \subseteq Nodes /\ subs \subseteq Nodes
          /\ heard \subseteq Nodes \X Nodes /\ relayed \subseteq Nodes \X Nodes

\* A closed hub holds sessions and carriers of its members only.
INV_OnlyMembersHeld == ~Open => (sessions \cup carriers) \subseteq Members

\* A closed hub carries a topic message only from a member to a member.
INV_OnlyMembersHear == ~Open => heard \subseteq Members \X Members

\* A closed hub relays only between two members.
INV_OnlyMembersRelayed == ~Open => relayed \subseteq Members \X Members

\* Each member eventually hears every other member: listed members still
\* replicate through a closed hub.
LIVE_MembersHear == \A a, b \in Members : (a # b) => <>(<<a, b>> \in heard)
====
