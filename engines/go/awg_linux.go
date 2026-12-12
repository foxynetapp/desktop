package main

/*
#include <stdlib.h>
*/
import "C"

import (
	"fmt"
	"unsafe"

	"github.com/amnezia-vpn/amneziawg-go/conn"
	"github.com/amnezia-vpn/amneziawg-go/device"
	awgtun "github.com/amnezia-vpn/amneziawg-go/tun"
)

// engine_awg_start creates the TUN device name (/dev/net/tun, MTU mtu) and runs AmneziaWG on it with the UAPI text
// uapi. The service sets the addresses, routes and DNS; this only moves packets. Returns a handle (stop it with
// engine_stop, which removes the device), or -1.
//
//export engine_awg_start
func engine_awg_start(name *C.char, uapi *C.char, n C.int, mtu C.int) C.longlong {
	t, err := awgtun.CreateTUN(C.GoString(name), int(mtu))
	if err != nil {
		return fail(fmt.Errorf("create the AmneziaWG device: %w", err))
	}
	dev := device.NewDevice(t, conn.NewDefaultBind(), device.NewLogger(device.LogLevelError, "amneziawg: "))
	if err := dev.IpcSet(string(C.GoBytes(unsafe.Pointer(uapi), n))); err != nil {
		dev.Close()
		return fail(fmt.Errorf("configure AmneziaWG: %w", err))
	}
	if err := dev.Up(); err != nil {
		dev.Close()
		return fail(fmt.Errorf("bring AmneziaWG up: %w", err))
	}
	return keep(awgInstance{dev})
}
