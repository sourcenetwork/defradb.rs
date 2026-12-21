// Command defradb-convert turns a stopped Go node's store into a block backup
// the Rust node imports: the same collections with their versions, indexes and
// flags, in the format `defradb backup import` reads.
//
// The Go node must be stopped, and its store is opened read-only, so the
// conversion never changes what it holds. An encrypted-at-rest store needs its
// keyring password in DEFRA_KEYRING_SECRET, as the Go node reads it.
//
// A version's lens migrations are carried with their wasm, so reads through a
// migration still migrate on the Rust node. Its relation fields, both sides
// with the shape of each field no definition block carries, and the collection
// set a circular schema makes are carried too.
//
// What is not carried, because a backup of this format holds none of it:
// searchable-encryption indexes and the tags they keep, which the Rust node
// re-creates after the migration; node access control (NAC), whose grants the
// operator re-adds on the Rust node; and the node's own keys and identity.
// A store holding a policied collection is refused rather than converted: the
// policy's body and relationships live in the node's separate ACP store, and a
// reference alone would let the Rust node synthesize a policy nobody chose. A
// store holding a migration placeholder is refused too, since Go mints a
// version it holds no definition of.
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

usage: defradb-convert <go-root> -o <file.car>

  <go-root>   the Go node's root directory (the one holding data/ and keys/)
  -o          the backup file to write

The store is opened read-only and the node must be stopped. An encrypted-at-rest
store needs its keyring password in DEFRA_KEYRING_SECRET, as the Go node reads it.

A version's lens migrations are carried, with their wasm, so reads through a
migration still migrate. Its relation fields and collection set are carried
too.

Not carried, because this backup format holds none of it:
  - documents: the collections arrive empty, and moving the documents is the
    phase that follows;
  - searchable-encryption indexes: the Rust node re-creates them after the
    migration;
  - node access control (NAC): the operator re-grants it on the Rust node;
  - the node's keys and identity.

A store holding a policied collection, a collection with a field default or an
array size constraint, a GraphQL interface collection, a migration placeholder,
a view whose query has a lens transform, a materialized view, or a collection
that generates embedding vectors automatically is refused by name rather than
converted: this backup format does not carry a policy's body, a field default
or size constraint, an interface's embedded-only bit, a placeholder's
definition, a view's transform or materialization, or an embedding
configuration. A backup path inside the source node's root is refused before
anything is written.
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
	// Flags may come before or after the root directory, as a user types them.
	reordered := make([]string, 0, len(args))
	var positional []string
	for i := 0; i < len(args); i++ {
		switch arg := args[i]; {
		case arg == "-o" || arg == "--o" || arg == "-created" || arg == "--created":
			reordered = append(reordered, arg)
			if i+1 < len(args) {
				i++
				reordered = append(reordered, args[i])
			}
		case strings.HasPrefix(arg, "-o=") || strings.HasPrefix(arg, "--o=") ||
			strings.HasPrefix(arg, "-created=") || strings.HasPrefix(arg, "--created="):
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
	stamped := false
	flags.Visit(func(visited *flag.Flag) {
		if visited.Name == "created" {
			stamped = true
		}
	})
	if len(positional) != 1 {
		flags.Usage()
		return errors.New("pass the Go node's root directory")
	}
	if *out == "" {
		return errors.New("pass the backup file with -o")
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
	report, err := convert.WriteFile(*out, s, convert.Options{Created: stamp})
	if err != nil {
		return err
	}

	var names []string
	for _, collection := range report.Collections {
		versions := "versions"
		if collection.Versions == 1 {
			versions = "version"
		}
		names = append(names, fmt.Sprintf("%s (%d %s)", collection.Name, collection.Versions, versions))
	}
	fmt.Printf("wrote %s: %d collections, %d blocks, trailer %s\n",
		*out, len(report.Collections), report.Blocks, report.Trailer)
	fmt.Printf("collections: %s\n", strings.Join(names, ", "))
	fmt.Println("the collections' documents are not carried: the restored node starts with them empty")
	return nil
}
