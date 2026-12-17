package main

import (
	"io"
	"os"
	"testing"
	"time"
)

// foxy-probe's stdout carries its frames: Xray's log (its "started" line, at warning) must go to stderr.
func TestXrayLogStaysOffStdout(t *testing.T) {
	r, w, err := os.Pipe()
	if err != nil {
		t.Fatal(err)
	}
	stdout := os.Stdout
	os.Stdout = w
	defer func() { os.Stdout = stdout }()
	inst, err := startXray([]byte(`{"outbounds":[{"protocol":"freedom"}]}`), true)
	if err != nil {
		t.Fatal(err)
	}
	time.Sleep(200 * time.Millisecond) // Xray logs from a goroutine
	inst.Close()
	restoreXrayLog()
	os.Stdout = stdout
	w.Close()
	if b, _ := io.ReadAll(r); len(b) > 0 {
		t.Fatalf("Xray wrote to stdout: %q", b)
	}
}
