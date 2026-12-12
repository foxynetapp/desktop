package main

import "context"

// platformContext: sing-box needs no platform interface on desktop.
func platformContext(ctx context.Context) context.Context { return ctx }

// fillStdio: stdio stays the process's own on desktop.
func fillStdio() {}
