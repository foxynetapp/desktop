//go:build with_purego

package main

import (
	"path/filepath"
	"reflect"
	"sync"
	"unsafe"

	"github.com/sagernet/cronet-go"
	"golang.org/x/sys/windows"
)

// naiveLibrary loads cronet (the naive outbound) from this DLL's own folder, where the service checked it: cronet's
// own search (the exe's folder, then PATH) could pick up another copy, and a failed load panics on first use.
var naiveLibrary = sync.OnceValue(func() error {
	var h windows.Handle
	self := (*uint16)(unsafe.Pointer(reflect.ValueOf(tid).Pointer()))
	flags := uint32(windows.GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | windows.GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT)
	if err := windows.GetModuleHandleEx(flags, self, &h); err != nil {
		return err
	}
	buf := make([]uint16, windows.MAX_LONG_PATH)
	n, err := windows.GetModuleFileName(h, &buf[0], uint32(len(buf)))
	if err != nil {
		return err
	}
	return cronet.LoadLibrary(filepath.Join(filepath.Dir(windows.UTF16ToString(buf[:n])), "libcronet.dll"))
})
