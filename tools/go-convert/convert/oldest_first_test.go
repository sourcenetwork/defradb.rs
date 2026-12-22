package convert

import (
	"strings"
	"testing"

	"github.com/sourcenetwork/defradb/client"
	"github.com/sourcenetwork/immutable"
)

// version is a collection version naming the version it was patched from.
func version(id, previous string) client.CollectionVersion {
	held := client.CollectionVersion{VersionID: id, CollectionID: "coll"}
	if previous != "" {
		held.PreviousVersion = immutable.Some(client.CollectionSource{
			SourceCollectionID: previous,
		})
	}
	return held
}

// TestVersionsAreOrderedOldestFirst requires each version after the one it
// migrates from, as the Rust exporter orders them: a fork is an order, not an
// error, and only a version that is its own ancestor is a cycle.
func TestVersionsAreOrderedOldestFirst(t *testing.T) {
	t.Run("a chain", func(t *testing.T) {
		// Given newest first, as a store's key order can be.
		got := ids(t, []client.CollectionVersion{
			version("v3", "v2"),
			version("v2", "v1"),
			version("v1", ""),
		})
		want := []string{"v1", "v2", "v3"}
		if strings.Join(got, " ") != strings.Join(want, " ") {
			t.Fatalf("ordered %v, want %v", got, want)
		}
	})

	t.Run("a fork", func(t *testing.T) {
		// Go's PatchCollection migrates an inactive version, so two versions
		// can both migrate from one: v1 has v2 and v3 patched from it.
		got := ids(t, []client.CollectionVersion{
			version("v3", "v1"),
			version("v1", ""),
			version("v2", "v1"),
		})
		want := []string{"v1", "v2", "v3"}
		if strings.Join(got, " ") != strings.Join(want, " ") {
			t.Fatalf("a fork was ordered %v, want %v", got, want)
		}
	})

	t.Run("a chain whose first version this store does not hold", func(t *testing.T) {
		got := ids(t, []client.CollectionVersion{
			version("v3", "v2"),
			version("v2", "v1"),
		})
		want := []string{"v2", "v3"}
		if strings.Join(got, " ") != strings.Join(want, " ") {
			t.Fatalf("ordered %v, want %v", got, want)
		}
	})

	t.Run("a cycle", func(t *testing.T) {
		_, err := oldestFirst([]client.CollectionVersion{
			version("v1", "v2"),
			version("v2", "v1"),
		})
		if err == nil {
			t.Fatal("a cycle in the versions was ordered")
		}
		if !strings.Contains(err.Error(), "cycle") {
			t.Fatalf("a cycle was refused without saying so: %v", err)
		}
	})
}

func ids(t *testing.T, held []client.CollectionVersion) []string {
	t.Helper()
	ordered, err := oldestFirst(held)
	if err != nil {
		t.Fatalf("order the versions: %v", err)
	}
	out := make([]string, len(ordered))
	for position, one := range ordered {
		out[position] = one.VersionID
	}
	return out
}
