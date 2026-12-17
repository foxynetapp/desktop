//go:build with_purego

package main

import (
	"sync"

	"github.com/sagernet/cronet-go"
)

// naiveLibrary loads cronet (the naive outbound) from this DLL's own folder, where the service checked it: cronet's
// own search (the exe's folder, then PATH) could pick up another copy, and a failed load panics on first use.
var naiveLibrary = sync.OnceValue(func() error {
	p, err := besideSelf("libcronet.dll")
	if err != nil {
		return err
	}
	return cronet.LoadLibrary(p)
})
