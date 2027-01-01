// Command age-data-keys sets the creation time of every data key of a stopped,
// encrypted-at-rest Go node to -age ago, and prints how old, in whole seconds,
// they then are on disk. The integration tests run it on a copy of a
// node before converting it; no release holds it.
package main

import (
	"flag"
	"fmt"
	"os"
	"time"

	"github.com/sourcenetwork/defradb-rs/tools/go-convert/agekeys"
)

func main() {
	age := flag.Duration("age", 0, "how long ago every data key was created, such as 480h")
	flag.Parse()
	if flag.NArg() != 1 {
		fmt.Fprintln(os.Stderr, "usage: age-data-keys [-age <duration>] <go-root>")
		os.Exit(2)
	}
	onDisk, err := agekeys.Age(flag.Arg(0), *age)
	if err != nil {
		fmt.Fprintln(os.Stderr, "error:", err)
		os.Exit(1)
	}
	fmt.Println(int64(onDisk / time.Second))
}
