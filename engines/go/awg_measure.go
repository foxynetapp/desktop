package main

/*
#include <stdlib.h>
*/
import "C"

import (
	"context"
	"fmt"
	"net"
	"net/netip"
	"strings"
	"time"
	"unsafe"

	"github.com/amnezia-vpn/amneziawg-go/conn"
	"github.com/amnezia-vpn/amneziawg-go/device"
	"github.com/amnezia-vpn/amneziawg-go/tun/netstack"
)

// engine_awg_measure: real delay through an AmneziaWG (or WireGuard) server without an adapter: the device runs on
// a userspace netstack with the tunnel's addresses and DNS servers (CSVs), and the GETs dial through it (realDelay,
// warmMs and followMs as engine_measure_batch). Returns ms, or -1 (see engine_last_error). The device is closed
// before return.
//
//export engine_awg_measure
func engine_awg_measure(uapi *C.char, n C.int, addrs, dns *C.char, mtu C.int, url *C.char, warmMs, followMs C.int) C.longlong {
	tdev, tnet, err := netstack.CreateNetTUN(parseAddrs(C.GoString(addrs)), parseAddrs(C.GoString(dns)), int(mtu))
	if err != nil {
		return fail(fmt.Errorf("netstack: %w", err))
	}
	dev := device.NewDevice(tdev, conn.NewDefaultBind(), device.NewLogger(device.LogLevelError, "amneziawg: "))
	defer dev.Close()
	if err := dev.IpcSet(string(C.GoBytes(unsafe.Pointer(uapi), n))); err != nil {
		return fail(fmt.Errorf("configure AmneziaWG: %w", err))
	}
	if err := dev.Up(); err != nil {
		return fail(fmt.Errorf("bring AmneziaWG up: %w", err))
	}
	dial := func(ctx context.Context, addr string) (net.Conn, error) { return tnet.DialContext(ctx, "tcp", addr) }
	d, err := realDelay(context.Background(), dial, C.GoString(url), time.Duration(warmMs)*time.Millisecond, time.Duration(followMs)*time.Millisecond)
	if err != nil {
		return fail(err)
	}
	return C.longlong(max(d.Milliseconds(), 1))
}

// parseAddrs reads a CSV of addresses, prefixes allowed ("10.0.0.2/32"); bad entries are skipped.
func parseAddrs(s string) (out []netip.Addr) {
	for _, f := range strings.Split(s, ",") {
		f = strings.TrimSpace(f)
		if p, err := netip.ParsePrefix(f); err == nil {
			out = append(out, p.Addr())
		} else if a, err := netip.ParseAddr(f); err == nil {
			out = append(out, a)
		}
	}
	return out
}
