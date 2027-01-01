package convert

import (
	"errors"
	"fmt"
	"sort"
	"strings"

	"github.com/ipfs/go-cid"
	"github.com/sourcenetwork/defradb/client"

	"github.com/sourcenetwork/defradb-rs/tools/go-convert/car"
	"github.com/sourcenetwork/defradb-rs/tools/go-convert/store"
)

// document is one document the conversion writes: its DocID, its collection,
// the heads of its composite history and its genesis.
type document struct {
	ref        store.DocRef
	collection *collection
	heads      []cid.Cid
	genesis    cid.Cid
}

// branch is one `@branchable` collection's own history.
type branch struct {
	collection *collection
	heads      []cid.Cid
}

// history is a document's or a collection's blocks, each after every block it
// links, with the encryption blocks apart, and the genesis among them.
type history struct {
	blocks      []cid.Cid
	encryptions []cid.Cid
	genesis     cid.Cid
}

// errPruned and errMissingKey say why a history could not be walked whole.
var (
	errPruned     = errors.New("a block of its history is not in the store")
	errMissingKey = errors.New("an encryption block its history names is not in the store")
)

// planDocuments reads every document the store holds, in DocID order, and
// every `@branchable` collection's heads, and walks each history once to
// refuse, before anything is written, a document whose history is not whole
// (naming every one), one whose encryption keys are missing, and keys the
// caller did not allow into the file.
func planDocuments(
	s *store.Store,
	collections []collection,
	includeKeys bool,
) ([]document, []branch, error) {
	shortIDs, err := s.CollectionShortIDs()
	if err != nil {
		return nil, nil, err
	}
	byShortID := make(map[uint64]*collection, len(collections))
	for i := range collections {
		short, held := shortIDs[collections[i].ID]
		if !held {
			continue
		}
		collections[i].shortID = short
		byShortID[short] = &collections[i]
	}

	var documents []document
	var pruned, missingKeys []string
	keys := false
	err = s.Documents(func(ref store.DocRef) error {
		owner, held := byShortID[ref.CollectionShortID]
		if !held {
			return fmt.Errorf(
				"document %s belongs to the collection with short ID %d, which the store "+
					"holds no definition of", ref.DocID, ref.CollectionShortID)
		}
		heads, err := s.DocumentHeads(ref.DocShortID)
		if err != nil {
			return err
		}
		if len(heads) == 0 {
			// A document with no commit to restore: the Rust exporter passes
			// one over too.
			return nil
		}
		walked, err := walkHistory(s, heads, nil)
		switch {
		case errors.Is(err, errPruned):
			pruned = append(pruned, ref.DocID)
			return nil
		case errors.Is(err, errMissingKey):
			missingKeys = append(missingKeys, ref.DocID)
			return nil
		case err != nil:
			return fmt.Errorf("document %s: %w", ref.DocID, err)
		}
		if !walked.genesis.Defined() {
			pruned = append(pruned, ref.DocID)
			return nil
		}
		keys = keys || len(walked.encryptions) > 0
		documents = append(documents, document{
			ref: ref, collection: owner, heads: heads, genesis: walked.genesis,
		})
		return nil
	})
	if err != nil {
		return nil, nil, err
	}

	var branches []branch
	for i := range collections {
		owner := &collections[i]
		if !owner.active.IsBranchable || owner.shortID == 0 {
			continue
		}
		heads, err := s.CollectionHeads(owner.shortID)
		if err != nil {
			return nil, nil, err
		}
		walked, err := walkHistory(s, heads, nil)
		switch {
		case errors.Is(err, errPruned):
			pruned = append(pruned, owner.name)
			continue
		case errors.Is(err, errMissingKey):
			missingKeys = append(missingKeys, owner.name)
			continue
		case err != nil:
			return nil, nil, fmt.Errorf("collection %s: %w", owner.name, err)
		}
		keys = keys || len(walked.encryptions) > 0
		branches = append(branches, branch{collection: owner, heads: heads})
	}

	if len(pruned) > 0 {
		sort.Strings(pruned)
		return nil, nil, fmt.Errorf(
			"cannot convert documents whose history is not whole: %s", strings.Join(pruned, ", "))
	}
	if len(missingKeys) > 0 {
		sort.Strings(missingKeys)
		return nil, nil, fmt.Errorf(
			"cannot convert documents whose encryption keys are missing: %s",
			strings.Join(missingKeys, ", "))
	}
	if keys && !includeKeys {
		return nil, nil, fmt.Errorf(
			"the backup would hold plaintext encryption keys: convert with --include-keys to allow it")
	}
	return documents, branches, nil
}

// writeDocuments writes each document's entry, then its encryption blocks,
// then its other blocks each after every block it links, and after every
// document each `@branchable` collection's entry and its own history.
func writeDocuments(
	archive *car.Archive,
	s *store.Store,
	documents []document,
	branches []branch,
	written map[string]bool,
) error {
	for _, doc := range documents {
		walked, err := walkHistory(s, doc.heads, written)
		if err != nil {
			return fmt.Errorf("document %s: %w", doc.ref.DocID, err)
		}
		collectionID, err := cid.Parse(doc.collection.ID)
		if err != nil {
			return err
		}
		state := car.DocState{
			Genesis:      doc.genesis,
			CollectionID: collectionID,
			Heads:        doc.heads,
		}
		// Every Go DocID is its genesis one; a store that says otherwise is
		// named in the entry rather than restored under another ID.
		if client.NewDocIDV0(doc.genesis).String() != doc.ref.DocID {
			state.DocID = doc.ref.DocID
		}
		if err := archive.Doc(state); err != nil {
			return err
		}
		if err := copyBlocks(archive, s, walked.encryptions, true); err != nil {
			return err
		}
		if err := copyBlocks(archive, s, walked.blocks, false); err != nil {
			return err
		}
	}
	for _, branch := range branches {
		collectionID, err := cid.Parse(branch.collection.ID)
		if err != nil {
			return err
		}
		walked, err := walkHistory(s, branch.heads, written)
		if err != nil {
			return fmt.Errorf("collection %s: %w", branch.collection.name, err)
		}
		if err := archive.Coll(car.CollState{CollectionID: collectionID, Heads: branch.heads}); err != nil {
			return err
		}
		if err := copyBlocks(archive, s, walked.encryptions, true); err != nil {
			return err
		}
		if err := copyBlocks(archive, s, walked.blocks, false); err != nil {
			return err
		}
	}
	return nil
}

// copyBlocks writes the blocks, read from the store Go keeps each kind in.
func copyBlocks(archive *car.Archive, s *store.Store, blocks []cid.Cid, encryption bool) error {
	for _, block := range blocks {
		read := s.ReadBlock
		if encryption {
			read = s.ReadEncryptionBlock
		}
		bytes, err := read(block)
		if err != nil {
			return err
		}
		if err := archive.Block(block, bytes); err != nil {
			return err
		}
	}
	return nil
}

// walkHistory returns the blocks the heads reach that written does not hold,
// each after every block it links, with the encryption blocks they name apart,
// and the genesis: the composite with no parent. Every block it returns is added
// to written; a nil written walks without marking anything.
//
// An encryption block is read from the store Go keeps document keys in, every
// other block from the block store. A block missing from its store fails with
// errMissingKey for an encryption block and errPruned for any other; a missing
// history block is reported before a missing key, whatever order they are met in.
func walkHistory(s *store.Store, heads []cid.Cid, written map[string]bool) (history, error) {
	var walked history
	if written == nil {
		written = make(map[string]bool)
	}
	keys := make(map[string]bool)
	// The first encryption block the history names that the store lacks. It is
	// reported only once the walk found no missing history block, so a history
	// that is not whole is never reported as a missing key.
	var missingKey cid.Cid
	type frame struct {
		cid    cid.Cid
		links  []cid.Cid
		next   int
		absent bool
	}
	open := make(map[string]bool)
	visit := func(c cid.Cid) (*frame, error) {
		if keys[c.KeyString()] {
			if _, err := s.ReadEncryptionBlock(c); err != nil {
				if errors.Is(err, store.ErrMissingBlock) {
					if !missingKey.Defined() {
						missingKey = c
					}
					return &frame{cid: c, absent: true}, nil
				}
				return nil, err
			}
			return &frame{cid: c}, nil
		}
		bytes, err := s.ReadBlock(c)
		if err != nil {
			if errors.Is(err, store.ErrMissingBlock) {
				return nil, fmt.Errorf("%w: %s", errPruned, c)
			}
			return nil, err
		}
		links, err := car.BlockLinks(c, bytes)
		if err != nil {
			return nil, err
		}
		shape, err := blockShape(bytes)
		if err != nil {
			return nil, fmt.Errorf("block %s: %w", c, err)
		}
		if shape.encryption.Defined() {
			keys[shape.encryption.KeyString()] = true
		}
		if shape.genesis && (!walked.genesis.Defined() || c.KeyString() < walked.genesis.KeyString()) {
			walked.genesis = c
		}
		return &frame{cid: c, links: links}, nil
	}
	var stack []*frame
	for _, head := range heads {
		if written[head.String()] || open[head.String()] {
			continue
		}
		root, err := visit(head)
		if err != nil {
			return history{}, err
		}
		open[head.String()] = true
		stack = append(stack, root)
		for len(stack) > 0 {
			top := stack[len(stack)-1]
			if top.next < len(top.links) {
				link := top.links[top.next]
				top.next++
				if written[link.String()] || open[link.String()] {
					continue
				}
				next, err := visit(link)
				if err != nil {
					return history{}, err
				}
				open[link.String()] = true
				stack = append(stack, next)
				continue
			}
			stack = stack[:len(stack)-1]
			delete(open, top.cid.String())
			if top.absent || written[top.cid.String()] {
				continue
			}
			written[top.cid.String()] = true
			if keys[top.cid.KeyString()] {
				walked.encryptions = append(walked.encryptions, top.cid)
			} else {
				walked.blocks = append(walked.blocks, top.cid)
			}
		}
	}
	if missingKey.Defined() {
		return history{}, fmt.Errorf("%w: %s", errMissingKey, missingKey)
	}
	return walked, nil
}

// shape is what the walk needs of a block: the encryption block it names, and
// whether it is a composite with no parent.
type shape struct {
	encryption cid.Cid
	genesis    bool
}

// blockShape reads a Go block's encryption link and whether it is a genesis
// composite. A block that is not a commit (a signature, a definition) has
// neither.
func blockShape(bytes []byte) (shape, error) {
	value, err := car.Decode(bytes)
	if err != nil {
		return shape{}, err
	}
	block, ok := value.(map[string]any)
	if !ok {
		return shape{}, nil
	}
	var found shape
	if link, ok := block["encryption"].(cid.Cid); ok {
		found.encryption = link
	}
	delta, ok := block["delta"].(map[string]any)
	if !ok {
		return found, nil
	}
	if _, composite := delta["composite"]; composite {
		heads, _ := block["heads"].([]any)
		found.genesis = len(heads) == 0
	}
	return found, nil
}
