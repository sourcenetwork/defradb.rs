package store

import (
	"encoding/json"
	"fmt"
	"strings"

	"github.com/sourcenetwork/defradb/client"
)

// The systemstore's key prefixes this tool reads.
const (
	collectionIDPrefix = "/collection/id/"
)

// collectionsPrefix is the rootstore key the collection versions sit under: the
// systemstore's namespace, then its `/collection/id/` prefix.
var collectionsPrefix = append([]byte{byte(SystemPrefix)}, collectionIDPrefix...)

// Collections returns every collection version the node holds, in the store's
// key order: a scan of just the `/collection/id/` keys, not of the whole
// systemstore.
func (s *Store) Collections() ([]client.CollectionVersion, error) {
	var versions []client.CollectionVersion
	err := s.ScanPrefix(collectionsPrefix, func(pair Pair) error {
		name := strings.TrimPrefix(string(pair.Key[1:]), collectionIDPrefix)
		var version client.CollectionVersion
		if err := json.Unmarshal(pair.Value, &version); err != nil {
			return fmt.Errorf("collection version %s does not decode: %w", name, err)
		}
		if version.VersionID == "" {
			version.VersionID = name
		}
		versions = append(versions, version)
		return nil
	})
	if err != nil {
		return nil, err
	}
	return versions, nil
}
