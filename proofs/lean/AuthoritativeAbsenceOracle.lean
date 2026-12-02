import AuthoritativeAbsence

-- A native test gives the observer's scope, permission, snapshot and access facts.
open AuthoritativeAbsence

-- Print only the projected answer, not the facts that produced it.
def answerName : Answer → String
  | .visible => "visible"
  | .denied => "denied"
  | .notFound => "notFound"
  | .unknown => "unknown"

-- A missing access decision is represented by "none"; bits use "0" and "1".
def main (args : List String) : IO UInt32 := do
  match args with
  | [authority, disclosure, presence, access] =>
    if [authority, disclosure, presence].all (fun bit => bit == "0" || bit == "1") &&
      ["0", "1", "none"].contains access then
      let allowed := if access == "none" then none else some (access == "1")
      IO.println (answerName (answer (authority == "1") (disclosure == "1") (presence == "1") allowed))
      return 0
    else
      IO.eprintln "expected authority, disclosure, presence (0 or 1), and access (0, 1, or none)"
      return 2
  | _ =>
    IO.eprintln "expected authority, disclosure, presence, and access"
    return 2
