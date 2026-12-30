---- MODULE CliRootdir ----
\* A user names a workspace by flag or environment. The loader reads its
\* config, prepares a datastore or keyring path, then a command uses it.
\* A relative name must not lead to a second workspace inside the first.
\* Rust: crates/entry-points/cli/src/config/mod.rs Config::resolve_rootdir,
\* load, resolve_paths, data_path and keyring_path. Both command paths
\* share these getters (commands/start/node.rs and commands/mod.rs).
EXTENDS Sequences                          \* A list records directory names in order.
CONSTANT Bug                               \* Each red run breaks one rule.
VARIABLES source, supplied, child, textRoot, stage, root, file, path  \* Inputs and locations.
vars == <<source, supplied, child, textRoot, stage, root, file, path>>  \* The complete run.
Cwd == <<"/", "cwd">>                     \* All calls start in one working directory.
Workspace == <<"/", "cwd", "workspace">>  \* The absolute name of the selected directory.
Join(base, name) ==                         \* Rust's path join for nonempty names.
    IF Head(name) = "/" THEN name           \* An absolute name needs no base.
    ELSE base \o name                       \* Otherwise put the base first.
Init ==                                     \* Choose a spelling and one path to follow.
    /\ source \in {"flag", "env"}           \* With a flag, the environment names another root.
    /\ supplied \in {<<"workspace">>, Workspace}  \* Either spelling selects the same files.
    /\ textRoot \in IF supplied = Workspace THEN {TRUE} ELSE BOOLEAN  \* cwd may not fit a string.
    /\ child \in {<<"data">>, <<"keys">>, <<"/", "elsewhere">>}  \* Include external paths.
    /\ stage = "select"                     \* The command has not yet loaded the file.
    /\ root = <<>> /\ file = <<>> /\ path = <<>>  \* No location has been selected yet.
Load ==                                     \* Choose the root and locate config.yaml.
    /\ stage = "select"                     \* This is the first step.
    /\ LET chosen == IF source = "flag" /\ Bug = "EnvWins"  \* A broken override.
                     THEN <<"other">> ELSE supplied          \* Normally use the winner.
       IN root' = CASE Bug = "Unanchored" -> chosen         \* Keep a relative root by mistake.
                    [] Bug = "RebaseRoot" -> Cwd \o chosen  \* Prefix even an absolute root.
                    [] OTHER -> Join(Cwd, chosen)             \* Anchor only a relative root.
    /\ file' = Join(Cwd, root' \o <<"config.yaml">>)  \* The OS reads a relative file from cwd.
    /\ path' = CASE textRoot /\ Bug = "RebaseChild" -> root' \o child  \* Ignore a leading slash.
                 [] ~textRoot /\ Bug = "Lossy" -> Join(<<"/", "replacement">>, child)  \* Change bytes.
                 [] ~textRoot /\ Bug # "Lossy" -> child  \* Keep the child for the getter.
                 [] OTHER -> Join(root', child)           \* Normally prepare the full name.
    /\ stage' = "consume"                   \* The config is ready for a command.
    /\ UNCHANGED <<source, supplied, child, textRoot>> \* Inputs are fixed for this run.
Consume ==                                  \* Use the effective path as a command would.
    /\ stage = "consume"                    \* Only after loading the configuration.
    /\ path' = Join(Cwd, Join(root, path))   \* The getter joins relative paths; the OS uses cwd.
    /\ stage' = "done"                       \* Record the final directory.
    /\ UNCHANGED <<source, supplied, child, textRoot, root, file>>  \* Keep the inputs and config.
Next == Load \/ Consume                     \* Both steps run in order.
Spec == Init /\ [][Next]_vars /\ WF_vars(Next)  \* A ready step cannot wait forever.
\* The check of the final path must be reached for every choice of inputs.
Reached == <>(stage = "done")
\* Both spellings read the selected workspace's file, even with a conflicting environment.
INV_Config == stage # "select" => file = Workspace \o <<"config.yaml">>
\* Relative data and keyring paths get exactly one workspace prefix.
INV_Once == (stage = "done" /\ Head(child) # "/") => path = Workspace \o child
\* A configured absolute path is never moved into the workspace.
INV_Absolute == (stage = "done" /\ Head(child) = "/") => path = child
====
