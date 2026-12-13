package convert

import (
	"bufio"
	"os"
	"path/filepath"

	"github.com/sourcenetwork/defradb-rs/tools/go-convert/store"
)

// WriteFile converts the store opened as s into the backup at path.
//
// The backup is written beside path and renamed onto it only once it is whole:
// a conversion that refuses leaves a file already at path untouched, and one
// that fails partway leaves no half backup where a reader would find it.
func WriteFile(path string, s *store.Store, options Options) (*Report, error) {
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
