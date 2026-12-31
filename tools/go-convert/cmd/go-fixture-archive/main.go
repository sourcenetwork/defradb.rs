// Command go-fixture-archive archives one object in a stopped Go node's local
// document ACP store, as its owner, through acp_core's own ArchiveObject: the
// object's relationships are removed and its owner's registration is kept,
// archived. The Go CLI has no command that archives an object, so a converter
// fixture holding an archived relationship is written through this one, on
// the store the Go node left.
package main

import (
	"context"
	"errors"
	"flag"
	"fmt"
	"os"
	"path/filepath"

	"github.com/sourcenetwork/acp_core/pkg/auth"
	"github.com/sourcenetwork/acp_core/pkg/runtime"
	"github.com/sourcenetwork/acp_core/pkg/services"
	"github.com/sourcenetwork/acp_core/pkg/types"
)

func main() {
	if err := run(); err != nil {
		fmt.Fprintln(os.Stderr, "error:", err)
		os.Exit(1)
	}
}

func run() error {
	root := flag.String("rootdir", "", "the stopped node's root directory")
	policy := flag.String("policy", "", "the ID of the policy the object is under")
	resource := flag.String("resource", "", "the object's resource")
	object := flag.String("object", "", "the object's ID: a DocID")
	owner := flag.String("owner", "", "the DID of the object's owner, which archives it")
	flag.Parse()
	if *root == "" || *policy == "" || *resource == "" || *object == "" || *owner == "" {
		return errors.New("pass --rootdir, --policy, --resource, --object and --owner")
	}

	// The directory the Go node keeps its local document ACP store in, as the
	// converter reads it (store/acp.go).
	manager, err := runtime.NewRuntimeManager(
		runtime.WithPersistentKV(filepath.Join(*root, "local_document_acp")))
	if err != nil {
		return fmt.Errorf("open the node's document ACP store: %w", err)
	}
	principal, err := types.NewDIDPrincipal(*owner)
	if err != nil {
		return errors.Join(err, manager.Terminate())
	}
	response, err := services.NewACPEngine(manager).ArchiveObject(
		auth.InjectPrincipal(context.Background(), principal),
		&types.ArchiveObjectRequest{
			PolicyId: *policy,
			Object:   &types.Object{Resource: *resource, Id: *object},
		})
	if err == nil && !response.RecordModified {
		err = fmt.Errorf("%s %s was archived already", *resource, *object)
	}
	if err != nil {
		return errors.Join(fmt.Errorf("archive %s %s: %w", *resource, *object, err), manager.Terminate())
	}
	return manager.Terminate()
}
