package store

import (
	"context"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"sort"

	dbm "github.com/cosmos/cosmos-db"
	"github.com/sourcenetwork/acp_core/pkg/runtime"
	"github.com/sourcenetwork/acp_core/pkg/services"
	"github.com/sourcenetwork/acp_core/pkg/types"
	raccoon "github.com/sourcenetwork/raccoondb"
	"github.com/syndtr/goleveldb/leveldb/opt"
)

// The Go node keeps its local document ACP in a LevelDB store of its own,
// `<root>/local_document_acp/acp-core.db`, which acp_core's runtime opens:
// Go's `dac.NewLocalDocumentACP` names the directory and acp_core's
// `runtime.WithPersistentKV` the database inside it.
const (
	documentACPDir = "local_document_acp"
	acpCoreDB      = "acp-core"
)

// errReadOnly is a write the conversion never makes: the store is read only.
var errReadOnly = errors.New("the Go node's document ACP store is open read-only")

// DocumentACP is a stopped Go node's local document ACP store, open
// read-only, read through acp_core's own engine so its policies and
// relationships decode as the Go node decoded them.
type DocumentACP struct {
	db      *dbm.GoLevelDB
	manager runtime.RuntimeManager
	engine  types.ACPEngineServer
}

// PolicyRecord is one policy the store holds: its ID and the definition its
// creator gave the Go node.
type PolicyRecord struct {
	ID         string
	Definition string
}

// OpenDocumentACP opens the document ACP store of the Go node whose root
// directory is root, read-only. A node that keeps none (one that never ran
// with local document ACP) answers nil and no error. A store without its LOCK
// file is refused: LevelDB writes one to open it, even read-only.
func (s *Store) OpenDocumentACP() (*DocumentACP, error) {
	dir := filepath.Join(s.root, documentACPDir)
	path := filepath.Join(dir, acpCoreDB+".db")
	if _, err := os.Stat(path); err != nil {
		if errors.Is(err, os.ErrNotExist) {
			return nil, nil
		}
		return nil, err
	}
	if _, err := os.Stat(filepath.Join(path, "LOCK")); err != nil {
		if errors.Is(err, os.ErrNotExist) {
			return nil, fmt.Errorf("the Go node's document ACP store %s has no LOCK file, which "+
				"opening it would write, and conversion never changes the store: start and stop "+
				"the Go node once, then convert", path)
		}
		return nil, err
	}
	db, err := dbm.NewGoLevelDBWithOpts(acpCoreDB, dir, &opt.Options{
		ReadOnly:       true,
		ErrorIfMissing: true,
	})
	if err != nil {
		return nil, fmt.Errorf("open the Go node's document ACP store %s read-only: %w", dir, err)
	}
	manager, err := runtime.NewRuntimeManager(runtime.WithKVStore(readOnlyKV{db: db}))
	if err != nil {
		_ = db.Close()
		return nil, fmt.Errorf("read the Go node's document ACP store: %w", err)
	}
	return &DocumentACP{db: db, manager: manager, engine: services.NewACPEngine(manager)}, nil
}

// Close releases the store.
func (a *DocumentACP) Close() error {
	return errors.Join(a.manager.Terminate(), a.db.Close())
}

// Policies returns every policy the store holds, in ID order.
func (a *DocumentACP) Policies() ([]PolicyRecord, error) {
	response, err := a.engine.ListPolicies(context.Background(), &types.ListPoliciesRequest{})
	if err != nil {
		return nil, fmt.Errorf("list the Go node's document ACP policies: %w", err)
	}
	policies := make([]PolicyRecord, 0, len(response.Records))
	for _, record := range response.Records {
		if record.Policy == nil {
			return nil, fmt.Errorf("the Go node's document ACP store holds a policy record with no policy")
		}
		policies = append(policies, PolicyRecord{
			ID:         record.Policy.Id,
			Definition: record.PolicyDefinition,
		})
	}
	sort.Slice(policies, func(i, j int) bool { return policies[i].ID < policies[j].ID })
	return policies, nil
}

// Relationships returns every relationship the store holds under the policy,
// the owner each registration made included.
func (a *DocumentACP) Relationships(policyID string) ([]*types.RelationshipRecord, error) {
	response, err := a.engine.FilterRelationships(context.Background(), &types.FilterRelationshipsRequest{
		PolicyId: policyID,
		Selector: &types.RelationshipSelector{
			ObjectSelector: &types.ObjectSelector{
				Selector: &types.ObjectSelector_Wildcard{Wildcard: &types.WildcardSelector{}},
			},
			RelationSelector: &types.RelationSelector{
				Selector: &types.RelationSelector_Wildcard{Wildcard: &types.WildcardSelector{}},
			},
			SubjectSelector: &types.SubjectSelector{
				Selector: &types.SubjectSelector_Wildcard{Wildcard: &types.WildcardSelector{}},
			},
		},
	})
	if err != nil {
		return nil, fmt.Errorf("read the relationships of policy %s: %w", policyID, err)
	}
	return response.Records, nil
}

// readOnlyKV is the store as acp_core's runtime reads it, refusing any write.
type readOnlyKV struct {
	db *dbm.GoLevelDB
}

var _ raccoon.KVStore = readOnlyKV{}

func (kv readOnlyKV) Get(key []byte) ([]byte, error) { return kv.db.Get(key) }

func (kv readOnlyKV) Has(key []byte) (bool, error) { return kv.db.Has(key) }

func (readOnlyKV) Set([]byte, []byte) error { return errReadOnly }

func (readOnlyKV) Delete([]byte) error { return errReadOnly }

// Iterator answers an iterator whose error, if opening it failed, is its own,
// as raccoon's KV wrapper answers one.
func (kv readOnlyKV) Iterator(start, end []byte) raccoon.Iterator {
	iterator, err := kv.db.Iterator(start, end)
	if err != nil {
		return failedIterator{err: err}
	}
	return iterator
}

// failedIterator is an iterator that could not be opened: invalid from the
// start, with the reason as its error.
type failedIterator struct {
	err error
}

func (failedIterator) Valid() bool    { return false }
func (failedIterator) Next()          {}
func (failedIterator) Key() []byte    { return nil }
func (failedIterator) Value() []byte  { return nil }
func (i failedIterator) Error() error { return i.err }
func (failedIterator) Close() error   { return nil }
