// Installed only in the Go executable used by the action-listing scenarios.
package action

import (
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"time"

	"github.com/sourcenetwork/defradb/client"
)

func testoHoldAction(collectionID string, action client.Action) error {
	dir := os.Getenv("DEFRA_TEST_ACTION_GATE")
	if dir == "" {
		return nil
	}
	armed := filepath.Join(dir, "armed")
	key, err := os.ReadFile(armed)
	if errors.Is(err, os.ErrNotExist) {
		return nil
	}
	if err != nil {
		return err
	}
	if string(key) != fmt.Sprintf("%d %s", action, collectionID) {
		return nil
	}

	if err := os.WriteFile(filepath.Join(dir, "entered"), nil, 0600); err != nil {
		return err
	}
	deadline := time.NewTimer(30 * time.Second)
	defer deadline.Stop()
	tick := time.NewTicker(10 * time.Millisecond)
	defer tick.Stop()
	for {
		select {
		case <-deadline.C:
			// Renaming and releasing both consume armed. Only one can win.
			err := os.Rename(armed, filepath.Join(dir, "expired"))
			if errors.Is(err, os.ErrNotExist) {
				return nil
			}
			return err
		case <-tick.C:
			_, err := os.Stat(armed)
			if errors.Is(err, os.ErrNotExist) {
				return nil
			}
			if err != nil {
				return err
			}
		}
	}
}
