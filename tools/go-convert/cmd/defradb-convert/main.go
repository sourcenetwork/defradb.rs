// Command defradb-convert turns a stopped Go node's store into a block backup
// the Rust node imports: the same collections with their versions, indexes and
// flags, and every document with its whole history, in the format `defradb
// backup import` reads.
//
// The Go node must be stopped, and its store is opened read-only, so the
// conversion never changes what it holds. An encrypted-at-rest store needs its
// keyring password in DEFRA_KEYRING_SECRET, as the Go node reads it.
//
// A version's lens migrations are carried with their wasm, so reads through a
// migration still migrate on the Rust node. Its relation fields, both sides
// with the shape of each field no definition block carries, and the collection
// set a circular schema makes are carried too. Document access control is
// carried from the node's local document ACP store: every policy, as the Rust
// node builds it from the same definition, and every relationship on a carried
// document or `@branchable` collection, its owner included.
//
// What is not carried, because a backup of this format holds none of it:
// searchable-encryption indexes and the tags they keep, which the Rust node
// re-creates after the migration; node access control (NAC), whose grants the
// operator re-adds on the Rust node; and the node's own keys and identity.
// A store holding a migration placeholder is refused, since Go mints a version
// it holds no definition of, and so is document access control the Rust node
// cannot hold, naming every rule and the documents it is on; with
// --lock-broken-access those documents are carried locked instead, owned by
// the node's own identity (or the --locked-owner DID) and shared with no one,
// so only the node's administrator, acting as that identity, reaches them.
package main

import (
	"errors"
	"flag"
	"fmt"
	"os"
	"strings"
	"time"

	"github.com/sourcenetwork/defradb-rs/tools/go-convert/convert"
	"github.com/sourcenetwork/defradb-rs/tools/go-convert/store"
)

const usage = `defradb-convert converts a stopped Go DefraDB node's store into a block backup.

usage: defradb-convert <go-root> -o <file.car> [--include-keys] [--lock-broken-access [--locked-owner <did>]]

  <go-root>             the Go node's root directory (the one holding data/ and keys/)
  -o                    the backup file to write
  --include-keys        write the keys of encrypted documents, in plaintext; without
                        it a store holding an encrypted document is refused
  --lock-broken-access  carry the documents a document access-control rule the Rust
                        node cannot carry is on, locked; without it such a store is
                        refused
  --locked-owner        the DID that owns the locked documents, in place of the node
                        identity the Go node's keyring holds

The store is opened read-only and the node must be stopped. An encrypted-at-rest
store needs its keyring password in DEFRA_KEYRING_SECRET, as the Go node reads it.

Every document is carried with its whole history, byte for byte, so the restored
node has the same document IDs and commits; deleted documents stay deleted. A
version's lens migrations are carried, with their wasm, so reads through a
migration still migrate. Its relation fields and collection set are carried
too. Indexes are rebuilt by the restore, so a store two of whose documents share
a unique index's value is refused, naming them. Document access control is
carried from the node's local document ACP store: every policy, and every
relationship on a carried document or @branchable collection, its owner
included, so the restored node shows each identity what the Go node showed it.

Not carried, because this backup format holds none of it:
  - searchable-encryption indexes: the Rust node re-creates them after the
    migration;
  - node access control (NAC): the operator re-grants it on the Rust node;
  - the node's keys and identity.

A store holding a collection with a field default or an array size constraint,
a GraphQL interface collection, a migration placeholder, a view whose query has
a lens transform, a materialized view, or a collection that generates embedding
vectors automatically is refused by name rather than converted: this backup
format does not carry a field default or size constraint, an interface's
embedded-only bit, a placeholder's definition, a view's transform or
materialization, or an embedding configuration. A backup path inside the
source node's root is refused before anything is written, and so is a document
ACP store with no LOCK file.

Document access control the Rust node cannot carry is refused, naming every
broken rule and the collection and documents it is on, all of them at once: a
policy the Rust node would refuse to add, a policied collection whose policy the
node's local document ACP store does not hold (or a node with no such store),
an archived relationship, and a relationship the Rust node's import would
refuse against its policy (an actor that is not a DID the Rust node accepts,
among them). With --lock-broken-access the store converts instead, and every
document such a rule is on is carried locked: its only relationship is its
owner, the node identity the Go node's keyring holds (node-identity-key), and
who reads it on the restored node follows from that. A Rust node started on
that keyring has that identity as its own. --locked-owner <did> names another
owner, such as the identity of the node the backup is restored into, and hands
the locked documents to whoever holds that DID's key; it must be the did:key a
node derives from a public key. With neither, a locking conversion is refused.
A collection under a
policy that cannot be carried is restored under the policy the Rust node uses
when it holds none (owner, admin, reader, updater, deleter), under the same
ID, with all its documents locked.
The conversion prints what it locked. On the Rust node, the node's
administrator acts as the owning identity (defradb client --identity-name
node-identity-key, or a token signed with its key) and grants relations on a
locked document with defradb client acp document relationship add. Ownership
itself cannot move off that identity through the CLI or HTTP API today; see
tools/go-convert/README.md.
`

func main() {
	switch err := run(os.Args[1:]); {
	case errors.Is(err, flag.ErrHelp):
	case err != nil:
		fmt.Fprintln(os.Stderr, "error:", err)
		os.Exit(1)
	}
}

func run(args []string) error {
	flags := flag.NewFlagSet("defradb-convert", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	flags.Usage = func() { fmt.Fprint(flags.Output(), usage) }
	out := flags.String("o", "", "the backup file to write")
	created := flags.Uint64("created", 0, "the Unix millisecond to stamp the backup with (default: now)")
	includeKeys := flags.Bool("include-keys", false,
		"write the keys of encrypted documents into the backup, in plaintext")
	lockBroken := flags.Bool("lock-broken-access", false,
		"carry the documents a broken document access-control rule is on, locked")
	lockedOwner := flags.String("locked-owner", "",
		"the DID that owns the locked documents (default: the node identity in the Go node's keyring)")
	// Flags may come before or after the root directory, as a user types them.
	reordered := make([]string, 0, len(args))
	var positional []string
	for i := 0; i < len(args); i++ {
		switch arg := args[i]; {
		case arg == "-o" || arg == "--o" || arg == "-created" || arg == "--created" ||
			arg == "-locked-owner" || arg == "--locked-owner":
			reordered = append(reordered, arg)
			if i+1 < len(args) {
				i++
				reordered = append(reordered, args[i])
			}
		case strings.HasPrefix(arg, "-o=") || strings.HasPrefix(arg, "--o=") ||
			strings.HasPrefix(arg, "-created=") || strings.HasPrefix(arg, "--created=") ||
			strings.HasPrefix(arg, "-locked-owner=") || strings.HasPrefix(arg, "--locked-owner="):
			reordered = append(reordered, arg)
		case arg == "-h" || arg == "--help":
			reordered = append(reordered, arg)
		case strings.HasPrefix(arg, "-"):
			// An unknown flag goes to the parser, which refuses it by name.
			reordered = append(reordered, arg)
		default:
			positional = append(positional, arg)
		}
	}
	if err := flags.Parse(reordered); err != nil {
		return err
	}
	// An explicit `--created 0` is the Unix epoch, and the same store converts
	// to the same bytes with it; only an omitted flag takes the current time.
	// The same holds for `--locked-owner ""`, which is a name, and not one.
	stamped, named := false, false
	flags.Visit(func(visited *flag.Flag) {
		switch visited.Name {
		case "created":
			stamped = true
		case "locked-owner":
			named = true
		}
	})
	if len(positional) != 1 {
		flags.Usage()
		return errors.New("pass the Go node's root directory")
	}
	if *out == "" {
		return errors.New("pass the backup file with -o")
	}
	if named && !*lockBroken {
		return errors.New("--locked-owner names who owns the documents --lock-broken-access locks: pass both")
	}
	// Options takes an empty LockedOwner as none, so an empty name is checked
	// here; convert.Run checks every other one.
	if named && *lockedOwner == "" {
		return convert.CheckLockedOwner(*lockedOwner)
	}
	root := positional[0]

	s, err := store.Open(root)
	if err != nil {
		return err
	}
	defer s.Close()

	stamp := *created
	if !stamped {
		stamp = uint64(time.Now().UnixMilli())
	}
	report, err := convert.WriteFile(*out, s, convert.Options{
		Created:          stamp,
		IncludeKeys:      *includeKeys,
		LockBrokenAccess: *lockBroken,
		LockedOwner:      *lockedOwner,
	})
	if err != nil {
		return err
	}

	var names []string
	for _, collection := range report.Collections {
		versions := "versions"
		if collection.Versions == 1 {
			versions = "version"
		}
		documents := "documents"
		if collection.Documents == 1 {
			documents = "document"
		}
		names = append(names, fmt.Sprintf("%s (%d %s, %d %s)",
			collection.Name, collection.Versions, versions, collection.Documents, documents))
	}
	fmt.Printf("wrote %s: %d collections, %d blocks, trailer %s\n",
		*out, len(report.Collections), report.Blocks, report.Trailer)
	fmt.Printf("collections: %s\n", strings.Join(names, ", "))
	if len(report.Locked) > 0 {
		fmt.Printf("locked %d objects: owned by %s and shared with no one, so only the node's "+
			"administrator, acting as that identity, reads, writes or shares them "+
			"(README: Rules the Rust node cannot carry)\n", len(report.Locked), report.LockedOwner)
		for _, locked := range report.Locked {
			object := "document " + locked.Object
			if locked.IsCollection {
				object = "the collection's own history (" + locked.Object + ")"
			}
			fmt.Printf("  %s %s, under policy %s resource %s:\n", locked.Collection, object,
				locked.Policy, locked.Resource)
			for _, reason := range locked.Reasons {
				fmt.Printf("    %s\n", reason)
			}
		}
	}
	for _, rule := range report.StandIns {
		fmt.Printf("carried as the Rust node's default policy: %s\n", rule)
	}
	for _, dropped := range report.Dropped {
		fmt.Printf("not carried, as it is on no document: %s\n", dropped)
	}
	return nil
}
