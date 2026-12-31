------------------------- MODULE CollectionDeleteSelector -------------------------
\* A client asks the HTTP handler to delete collections and may repeat either query key.
\* The first name supplies the whole comma-separated batch. Only the first active-only
\* value sets the scope; leaving it out asks for all versions. Later values must never
\* change either choice or rescue a bad boolean. A missing or empty first batch must never cause deletion.
\* Rust: crates/surfaces/http/src/handlers/collections.rs delete_collections_by_names
EXTENDS Naturals, Sequences                               \* Count values and keep them in request order.
CONSTANT Mode                                             \* Use the handler's rule or plant one fault.
VARIABLES phase, names, scopes, name, scope, sent, batch, active \* Track the step, inputs, choices and outgoing call.
vars == <<phase,names,scopes,name,scope,sent,batch,active>> \* These fields describe one request from start to finish.
\* Include empty and comma-only first values followed by a name that would otherwise be valid.
Names == {<<>>,<<"users">>,<<"users","books">>,<<"books","users">>,<<"pair","users">>, \* Keep repeated names in their query order.
          <<"","users">>,<<",,","users">>}                 \* An empty first batch cannot be replaced by a later one.
Scopes == {<<>>,<<"yes">>,<<"no">>,<<"yes","no">>,<<"no","yes">>,<<"bad","yes">>,<<"yes","bad">>} \* Model true, false and invalid text as yes, no and bad.
Init == /\ phase="select" /\ names \in Names /\ scopes \in Scopes \* Try each combination of name and active-only lists.
        /\ name="none" /\ scope="none" /\ sent=FALSE /\ batch = <<>> /\ active=FALSE \* Nothing has been selected or sent yet.
Pick(xs,last,d) == IF Len(xs)=0 THEN d ELSE IF last THEN xs[Len(xs)] ELSE Head(xs) \* Use the default only for absence; a faulty lookup takes the last value.
Select == /\ phase="select" /\ phase'="validate"          \* Choose both values before checking them.
          /\ name'=Pick(names,Mode="Name","none")          \* Keep the first name unless testing last-name selection.
          /\ scope'=Pick(scopes,Mode="Scope",IF Mode="Default" THEN "yes" ELSE "no") \* Normally take the first scope or all versions if absent.
          /\ UNCHANGED <<names,scopes,sent,batch,active>>  \* Selection neither rewrites the query nor calls the service.
Dispatch == /\ phase="validate" /\ phase'="done"           \* Finish by sending the batch or rejecting the request.
            /\ sent'=((name \notin {"none", "", ",,"} \/ Mode="Missing") /\ (scope#"bad" \/ Mode="Bad")) \* Neither an empty batch nor a bad scope may cause deletion.
            /\ active'=(sent' /\ scope="yes")              \* Limit deletion to active versions only on a true request flag.
            /\ batch'=(IF ~sent' THEN <<>> ELSE IF name="pair" /\ Mode#"Csv" THEN <<"users","books">> ELSE <<name>>) \* Send nothing on rejection; normally split the two-name value.
            /\ UNCHANGED <<names,scopes,name,scope>>       \* Keep the inputs and choices for comparison.
Next == Select \/ Dispatch                                 \* The current step determines which action can run.
Expected == IF Len(names)=0 THEN <<>> ELSE IF Head(names)="pair" THEN <<"users","books">> ELSE <<Head(names)>> \* Read the expected batch directly from the first name value.
Valid == Len(names)>0 /\ Head(names) \notin {"", ",,"} /\ (Len(scopes)=0 \/ Head(scopes)#"bad") \* Check the first occurrences before accepting the request.
\* Only valid requests reach the service, with exactly the first batch and the scope set by the first flag or its default.
INV_First == phase="done" =>                               \* Compare the result once the handler finishes.
  /\ sent=Valid                                            \* Send every valid request and reject every invalid one.
  /\ batch=(IF Valid THEN Expected ELSE <<>>)              \* Keep all and only the first value's names on success.
  /\ active=(Valid /\ Len(scopes)>0 /\ Head(scopes)="yes")  \* Only an explicit first true flag on a valid request selects active versions alone.
Spec == Init /\ [][Next]_vars                              \* Start with a request and allow each step or no change.
================================================================================
