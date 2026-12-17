package main

import (
	"bufio"
	"fmt"
	"os"
	"time"

	"golang.org/x/sys/unix"
)

// tid: exported calls run on their caller's thread, so each caller reads its own engine_last_error.
func tid() int { return unix.Gettid() }

// wintunLibrary: Windows only (Xray's TUN).
func wintunLibrary() error { return nil }

// labelled is a path sing-box can log to (a pipe) whose lines reach stderr tagged with label: sing-box logs per
// instance, so each of the parallel probes says whose line it is. done waits (<= 1 s) for the last line.
func labelled(label string) (path string, done func(), err error) {
	r, w, err := os.Pipe()
	if err != nil {
		return "", nil, err
	}
	finished := make(chan struct{})
	go func() {
		defer close(finished)
		defer r.Close()
		s := bufio.NewScanner(r)
		s.Buffer(make([]byte, 64<<10), 1<<20)
		for s.Scan() {
			// the tag after the text: the app reads a line's level from its first words
			fmt.Fprintf(os.Stderr, "%s [probe %s]\n", s.Text(), label)
		}
	}()
	return fmt.Sprintf("/proc/self/fd/%d", w.Fd()), func() {
		w.Close()
		select {
		case <-finished:
		case <-time.After(time.Second):
		}
	}, nil
}

