// Command age-data-keys sets the creation time of every data key of a stopped,
// encrypted-at-rest Go node to -age ago. The integration tests run it on a copy
// of a node before converting it; no release holds it.
package main

import (
	"flag"
	"fmt"
	"os"

	"github.com/sourcenetwork/defradb-rs/tools/go-convert/agekeys"
)

func main() {
	age := flag.Duration("age", 0, "how long ago every data key was created, such as 480h")
	flag.Parse()
	if flag.NArg() != 1 {
		fmt.Fprintln(os.Stderr, "usage: age-data-keys [-age <duration>] <go-root>")
		os.Exit(2)
	}
	if err := agekeys.Age(flag.Arg(0), *age); err != nil {
		fmt.Fprintln(os.Stderr, "error:", err)
		os.Exit(1)
	}
}
