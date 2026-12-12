//go:build !windows || !with_purego

package main

// naiveLibrary: cronet's own search finds its library (Limitation: on Linux not pinned to this library's folder).
func naiveLibrary() error { return nil }
