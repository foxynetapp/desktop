//go:build windows

/* SPDX-License-Identifier: MIT
 *
 * Copyright (C) 2017-2021 WireGuard LLC. All Rights Reserved.
 */

// Replaces upstream's dll.go (wintun.go and session.go are upstream's, unchanged). Wintun allows one copy per process:
// a second one fails to open Wintun's private namespace (ERROR_DUP_NAME) on every adapter it creates. sing-tun (the
// sing-box TUN and AmneziaWG) loads its embedded copy from memory, so this binding (Xray's TUN) resolves every export
// from that same copy instead of loading wintun.dll.
// shortcut: tied to sing-tun's internal names below; a sing-tun update that renames them fails the link, then follow it.

package wintun

import (
	"sync"
	"sync/atomic"
	"unsafe"
)

//go:linkname singDLL github.com/sagernet/sing-tun/internal/wintun.modwintun
var singDLL unsafe.Pointer

//go:linkname singNewProc github.com/sagernet/sing-tun/internal/wintun.(*lazyDLL).NewProc
func singNewProc(d unsafe.Pointer, name string) unsafe.Pointer

//go:linkname singFind github.com/sagernet/sing-tun/internal/wintun.(*lazyProc).Find
func singFind(p unsafe.Pointer) error

//go:linkname singAddr github.com/sagernet/sing-tun/internal/wintun.(*lazyProc).Addr
func singAddr(p unsafe.Pointer) uintptr

// newLazyDLL ignores onLoad (upstream's logger): the logger is the copy's, shared with sing-tun, which sets none.
func newLazyDLL(name string, onLoad func(d *lazyDLL)) *lazyDLL {
	return &lazyDLL{Name: name}
}

type lazyDLL struct {
	Name string
}

func (d *lazyDLL) NewProc(name string) *lazyProc {
	return &lazyProc{Name: name}
}

type lazyProc struct {
	Name string
	mu   sync.Mutex
	addr uintptr
}

// Find looks the export up at call time: sing-tun's copy is set up by its package's init, not ordered before ours.
func (p *lazyProc) Find() error {
	if atomic.LoadUintptr(&p.addr) != 0 {
		return nil
	}
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.addr != 0 {
		return nil
	}
	sp := singNewProc(singDLL, p.Name)
	if err := singFind(sp); err != nil {
		return err
	}
	atomic.StoreUintptr(&p.addr, singAddr(sp))
	return nil
}

func (p *lazyProc) Addr() uintptr {
	if err := p.Find(); err != nil {
		panic(err)
	}
	return p.addr
}

// Version is "unknown": the copy is mapped from memory, with no module handle to read its version resource from.
func Version() string { return "unknown" }
