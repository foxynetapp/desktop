package main

import (
	"path/filepath"
	"reflect"
	"sync"
	"unsafe"

	"golang.org/x/sys/windows"
)

// tid: exported calls run on their caller's thread, so each caller reads its own engine_last_error.
func tid() int { return int(windows.GetCurrentThreadId()) }

// labelled: sing-box opens its log output by path, and Windows has no path for an open pipe.
// Limitation: probe lines go to stderr untagged, so parallel probes' lines can't say whose they are.
func labelled(string) (path string, done func(), err error) { return "stderr", func() {}, nil }

// besideSelf is name in this DLL's own folder, where the service checked the engine DLLs (the portable service's
// private copy, not the exe's folder).
func besideSelf(name string) (string, error) {
	var h windows.Handle
	self := (*uint16)(unsafe.Pointer(reflect.ValueOf(tid).Pointer()))
	flags := uint32(windows.GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | windows.GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT)
	if err := windows.GetModuleHandleEx(flags, self, &h); err != nil {
		return "", err
	}
	buf := make([]uint16, windows.MAX_LONG_PATH)
	n, err := windows.GetModuleFileName(h, &buf[0], uint32(len(buf)))
	if err != nil {
		return "", err
	}
	return filepath.Join(filepath.Dir(windows.UTF16ToString(buf[:n])), name), nil
}

// wintunLibrary loads wintun.dll (Xray's TUN) from this DLL's folder. The wintun package's own bare-name load then
// finds it already loaded, instead of searching the exe's folder (others may write it in the portable build).
var wintunLibrary = sync.OnceValue(func() error {
	p, err := besideSelf("wintun.dll")
	if err != nil {
		return err
	}
	_, err = windows.LoadLibraryEx(p, 0, windows.LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR|windows.LOAD_LIBRARY_SEARCH_SYSTEM32)
	return err
})
