package main

/*
#include <stdlib.h>
*/
import "C"

import (
	"strings"

	"github.com/amnezia-vpn/amneziawg-go/device"
)

// AmneziaWG (also plain WireGuard) on amneziawg-go: the platform-independent parts (Android hands in a VpnService fd).

type awgInstance struct{ dev *device.Device }

func (a awgInstance) Close() error           { a.dev.Close(); return nil }
func (a awgInstance) device() *device.Device { return a.dev }

// An instance running AmneziaWG: a plain one, or one on the L3 bridge (Android).
type awgRunner interface{ device() *device.Device }

// engine_awg_handshaken: 1 when every peer has completed a handshake, 0 if not yet, -1 for a bad handle.
//
//export engine_awg_handshaken
func engine_awg_handshaken(h C.longlong) C.int {
	mu.Lock()
	i, ok := running[int64(h)]
	mu.Unlock()
	a, isAwg := i.(awgRunner)
	if !ok || !isAwg {
		return -1
	}
	state, err := a.device().IpcGet()
	if err != nil {
		return 0
	}
	peers, done := 0, 0
	for _, line := range strings.Split(state, "\n") {
		if strings.HasPrefix(line, "public_key=") {
			peers++
		}
		if strings.HasPrefix(line, "last_handshake_time_sec=") && line != "last_handshake_time_sec=0" {
			done++
		}
	}
	if peers > 0 && done == peers {
		return 1
	}
	return 0
}
