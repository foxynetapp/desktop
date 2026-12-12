package main

/*
#include <stdlib.h>
*/
import "C"

import (
	"fmt"
	"os"
	"unsafe"

	"github.com/amnezia-vpn/amneziawg-go/conn"
	"github.com/amnezia-vpn/amneziawg-go/device"
	awgtun "github.com/amnezia-vpn/amneziawg-go/tun"
	stun "github.com/sagernet/sing-tun"
)

// AmneziaWG: amneziawg-go (userspace) on a Wintun adapter made through sing-tun's embedded Wintun copy
// (one copy per process; amneziawg-go's own tun package would load a second, wintun.dll). The service
// configures addresses, routes and DNS on the adapter; this only moves packets.

// wintunDevice adapts sing-tun's Windows TUN to amneziawg-go's tun.Device (one packet per call).
type wintunDevice struct {
	t      stun.WinTun
	name   string
	mtu    int
	events chan awgtun.Event
}

func (d *wintunDevice) File() *os.File { return nil }

func (d *wintunDevice) Read(bufs [][]byte, sizes []int, offset int) (int, error) {
	n, err := d.t.Read(bufs[0][offset:])
	if err != nil {
		return 0, err
	}
	sizes[0] = n
	return 1, nil
}

func (d *wintunDevice) Write(bufs [][]byte, offset int) (int, error) {
	for i, b := range bufs {
		if _, err := d.t.Write(b[offset:]); err != nil {
			return i, err
		}
	}
	return len(bufs), nil
}

func (d *wintunDevice) MTU() (int, error)           { return d.mtu, nil }
func (d *wintunDevice) Name() (string, error)       { return d.name, nil }
func (d *wintunDevice) Events() <-chan awgtun.Event { return d.events }
func (d *wintunDevice) BatchSize() int              { return 1 }
func (d *wintunDevice) Close() error {
	err := d.t.Close()
	close(d.events)
	return err
}

// engine_awg_start creates adapter name (MTU mtu) and runs AmneziaWG with the UAPI text uapi (the service
// builds it from core's typed config). Returns a handle (stop it with engine_stop), or -1.
//
//export engine_awg_start
func engine_awg_start(name *C.char, uapi *C.char, n C.int, mtu C.int) C.longlong {
	adapter := C.GoString(name)
	cfg := string(C.GoBytes(unsafe.Pointer(uapi), n))
	t, err := stun.New(stun.Options{Name: adapter, MTU: uint32(mtu), EXP_ExternalConfiguration: true})
	if err != nil {
		return fail(fmt.Errorf("create the AmneziaWG adapter: %w", err))
	}
	d := &wintunDevice{t: t, name: adapter, mtu: int(mtu), events: make(chan awgtun.Event, 1)}
	d.events <- awgtun.EventUp
	logger := device.NewLogger(device.LogLevelError, "amneziawg: ")
	dev := device.NewDevice(d, conn.NewDefaultBind(), logger)
	if err := dev.IpcSet(cfg); err != nil {
		dev.Close()
		return fail(fmt.Errorf("configure AmneziaWG: %w", err))
	}
	if err := dev.Up(); err != nil {
		dev.Close()
		return fail(fmt.Errorf("bring AmneziaWG up: %w", err))
	}
	return keep(awgInstance{dev})
}
