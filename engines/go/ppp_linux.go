package main

/*
#include <stdlib.h>
*/
import "C"

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"net/netip"
	"os"
	"sync"
	"syscall"
	"time"

	stun "github.com/sagernet/sing-tun"
)

// systemProfile is the part of core's `system_vpn::Profile` the userspace runners read.
type systemProfile struct {
	Kind     string  `json:"kind"`
	Host     string  `json:"host"`
	Username string  `json:"username"`
	Password string  `json:"password"`
	PppAuth  pppAuth `json:"ppp_auth"`
}

// pppTunnel is a PPP link carried to its own TUN device: packets from the device go out as PPP, PPP IP to it.
type pppTunnel struct {
	link  interface{ Close() error }
	ppp   *ppp
	tun   stun.Tun
	res   pppResult
	close sync.Once
}

func (t *pppTunnel) Close() error {
	t.close.Do(func() {
		// the device first: the link's goodbye is a network write that may stall, and the user's traffic must
		// leave the dead tunnel at once
		t.tun.Close()
		t.link.Close()
	})
	return nil
}

// pppDevice is the TUN device a PPP tunnel gets. The service adds its routes and DNS (engine_ppp_info).
const pppDevice = "foxy-ppp"

// openPPPTun creates the device with the address the server assigned; no routes (the service's network plan).
func openPPPTun(res pppResult) (stun.Tun, error) {
	if !res.Addr.Is4() {
		return nil, fmt.Errorf("the server assigned no IPv4 address")
	}
	t, err := stun.New(stun.Options{Name: pppDevice, MTU: uint32(res.MTU), Inet4Address: []netip.Prefix{netip.PrefixFrom(res.Addr, 32)}})
	if err != nil {
		return nil, fmt.Errorf("create the PPP device: %w", err)
	}
	if err := t.Start(); err != nil {
		t.Close()
		return nil, fmt.Errorf("start the PPP device: %w", err)
	}
	return t, nil
}

func runPPPTunnel(link interface{ Close() error }, p *ppp, res pppResult) (*pppTunnel, error) {
	tun, err := openPPPTun(res)
	if err != nil {
		link.Close()
		return nil, err
	}
	t := &pppTunnel{link: link, ppp: p, tun: tun, res: res}
	p.start(func(pkt []byte) { tun.Write(pkt) })
	go func() {
		buf := make([]byte, 65535)
		for {
			n, err := tun.Read(buf)
			if err != nil {
				p.fail(fmt.Errorf("the VPN interface closed: %w", err))
				return
			}
			if err := p.sendIP(buf[:n]); err != nil {
				p.fail(err)
				return
			}
		}
	}()
	go keepalive(p)
	return t, nil
}

// keepalive sends an LCP echo only after a minute without anything from the server, and gives up after three
// minutes of silence. While traffic flows the timer just re-arms (no periodic sends).
func keepalive(p *ppp) {
	t := time.NewTimer(time.Minute)
	defer t.Stop()
	for {
		select {
		case <-p.Done():
			return
		case <-t.C:
			idle := p.idle()
			switch {
			case idle >= 3*time.Minute:
				p.fail(errors.New("the server stopped answering"))
				return
			case idle >= time.Minute:
				p.echo()
				t.Reset(time.Minute)
			default:
				t.Reset(time.Minute - idle)
			}
		}
	}
}

// protectedDial: the service routes the server's address outside the tunnel (its bypass routes).
func protectedDial(addr string) func(ctx context.Context) (net.Conn, error) {
	return func(ctx context.Context) (net.Conn, error) {
		d := net.Dialer{Timeout: 15 * time.Second}
		return d.DialContext(ctx, "tcp", addr)
	}
}

// engine_sstp_start connects an SSTP profile (core's system_vpn::Profile JSON) to addr ("ip:port", resolved by
// the service outside the tunnel), authenticates, creates the foxy-ppp device and
// returns a handle once IP flows (blocks up to 30 s), or -1 (engine_last_error). engine_ppp_wait reports its end.
//
//export engine_sstp_start
func engine_sstp_start(profile *C.char, addr *C.char) C.longlong {
	var pr systemProfile
	if err := json.Unmarshal([]byte(C.GoString(profile)), &pr); err != nil {
		return fail(fmt.Errorf("read the SSTP profile: %w", err))
	}
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()
	link, res, err := dialSSTP(ctx, protectedDial(C.GoString(addr)), pr.Host, pr.Username, pr.Password, pr.PppAuth)
	if err != nil {
		return fail(err)
	}
	t, err := runPPPTunnel(link, link.ppp, res)
	if err != nil {
		return fail(err)
	}
	return keep(t)
}

// engine_ppp_wait blocks until the PPP tunnel h ends and returns why (malloc'd, free with engine_free), or NULL
// when it was stopped with engine_stop or doesn't exist.
//
//export engine_ppp_wait
func engine_ppp_wait(h C.longlong) *C.char {
	mu.Lock()
	i, ok := running[int64(h)]
	mu.Unlock()
	t, isPPP := i.(*pppTunnel)
	if !ok || !isPPP {
		return nil
	}
	err := t.ppp.Err()
	mu.Lock()
	_, still := running[int64(h)]
	mu.Unlock()
	if !still || err == nil || err.Error() == "closed" {
		return nil
	}
	return C.CString(err.Error())
}

// engine_l2tp_start runs L2TP + PPP for an L2TP/IPsec profile over fd: the Go end of libfoxyike's socketpair
// (transport-mode ESP to the server; ownership passes here). Blocks until IP flows (<= 30 s), then builds the
// foxy-ppp device. Returns a handle, or -1 (engine_last_error); engine_ppp_wait reports its end.
//
//export engine_l2tp_start
func engine_l2tp_start(fd C.int, profile *C.char) C.longlong {
	var pr systemProfile
	if err := json.Unmarshal([]byte(C.GoString(profile)), &pr); err != nil {
		syscall.Close(int(fd))
		return fail(fmt.Errorf("read the L2TP profile: %w", err))
	}
	f := os.NewFile(uintptr(fd), "l2tp")
	conn, err := net.FileConn(f)
	f.Close()
	if err != nil {
		return fail(fmt.Errorf("the L2TP transport: %w", err))
	}
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()
	link, res, err := dialL2TP(ctx, conn, pr.Username, pr.Password, pr.PppAuth)
	if err != nil {
		return fail(err)
	}
	t, err := runPPPTunnel(link, link.ppp, res)
	if err != nil {
		return fail(err)
	}
	return keep(t)
}

// engine_ppp_info: a running PPP tunnel's device, address, MTU and the server's DNS servers, as JSON (malloc'd,
// free with engine_free), or NULL for a bad handle.
//
//export engine_ppp_info
func engine_ppp_info(h C.longlong) *C.char {
	mu.Lock()
	i := running[int64(h)]
	mu.Unlock()
	t, ok := i.(*pppTunnel)
	if !ok {
		return nil
	}
	dns := make([]string, 0, len(t.res.DNS))
	for _, d := range t.res.DNS {
		dns = append(dns, d.String())
	}
	b, _ := json.Marshal(map[string]any{"name": pppDevice, "addr": t.res.Addr.String(), "mtu": t.res.MTU, "dns": dns})
	return C.CString(string(b))
}
