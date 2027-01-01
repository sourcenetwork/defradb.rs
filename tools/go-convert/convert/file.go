package convert

import (
	"bufio"
	"fmt"
	"os"
	"path/filepath"
	"strings"

	"github.com/sourcenetwork/defradb-rs/tools/go-convert/store"
)

// WriteFile converts the store opened as s into the backup at path.
//
// The backup is written beside path and renamed onto it only once it is whole:
// a conversion that refuses leaves a file already at path untouched, and one
// that fails partway leaves no half backup where a reader would find it.
// The destination must lie outside the source node's root: a backup written
// inside it could replace a file of the store it is reading, such as Badger's
// manifest.
func WriteFile(path string, s *store.Store, options Options) (*Report, error) {
	if err := checkDestination(path, s.Root()); err != nil {
		return nil, err
	}
	// Created in the target's directory, so the rename is a rename and not a
	// copy across filesystems.
	file, err := os.CreateTemp(filepath.Dir(path), "."+filepath.Base(path)+".tmp*")
	if err != nil {
		return nil, err
	}
	partial := file.Name()
	whole := false
	defer func() {
		if !whole {
			file.Close()
			os.Remove(partial)
		}
	}()

	writer := bufio.NewWriterSize(file, 1<<20)
	report, err := Run(s, writer, options)
	if err != nil {
		return nil, err
	}
	if err := writer.Flush(); err != nil {
		return nil, err
	}
	if err := file.Close(); err != nil {
		return nil, err
	}
	if err := os.Rename(partial, path); err != nil {
		return nil, err
	}
	whole = true
	return report, nil
}

// checkDestination refuses a backup path inside the source store, resolving
// symlinks on the node root, its data and keys directories, and the
// destination's parent so neither an output symlink nor a source directory
// linked outside the root can bypass the check.
func checkDestination(path, root string) error {
	protected, err := protectedSourceDirs(root)
	if err != nil {
		return err
	}
	resolvedParent, err := filepath.EvalSymlinks(filepath.Dir(path))
	if err != nil {
		return fmt.Errorf("resolve the backup directory for %s: %w", path, err)
	}
	resolvedParent, err = filepath.Abs(resolvedParent)
	if err != nil {
		return fmt.Errorf("resolve the backup directory for %s: %w", path, err)
	}
	destination := filepath.Join(resolvedParent, filepath.Base(path))
	for _, dir := range protected {
		relative, err := filepath.Rel(dir, destination)
		if err == nil && relative != ".." && !strings.HasPrefix(relative, ".."+string(filepath.Separator)) {
			return fmt.Errorf(
				"backup path %s is inside the source store %s, which conversion never changes: "+
					"choose a path outside it", path, root)
		}
	}
	return nil
}

// protectedSourceDirs returns the resolved node root, data, keys and
// document ACP directories. A missing keys or document ACP directory is
// skipped, since the store can be opened without either.
func protectedSourceDirs(root string) ([]string, error) {
	var dirs []string
	seen := make(map[string]bool)
	acp := filepath.Join(root, "local_document_acp")
	for _, candidate := range []string{
		root, filepath.Join(root, "data"), filepath.Join(root, "keys"),
		acp, filepath.Join(acp, "acp-core.db"),
	} {
		resolved, err := filepath.EvalSymlinks(candidate)
		if os.IsNotExist(err) {
			continue
		}
		if err != nil {
			return nil, fmt.Errorf("resolve the source store directory %s: %w", candidate, err)
		}
		resolved, err = filepath.Abs(resolved)
		if err != nil {
			return nil, fmt.Errorf("resolve the source store directory %s: %w", candidate, err)
		}
		if !seen[resolved] {
			seen[resolved] = true
			dirs = append(dirs, resolved)
		}
	}
	return dirs, nil
}
