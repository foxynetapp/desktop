package main

import "golang.org/x/sys/windows"

// tid: exported calls run on their caller's thread, so each caller reads its own engine_last_error.
func tid() int { return int(windows.GetCurrentThreadId()) }

// labelled: sing-box opens its log output by path, and Windows has no path for an open pipe.
// Limitation: probe lines go to stderr untagged, so parallel probes' lines can't say whose they are.
func labelled(string) (path string, done func(), err error) { return "stderr", func() {}, nil }
