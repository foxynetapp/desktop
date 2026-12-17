package main

/*
#include <stdlib.h>
*/
import "C"

import (
	"context"
	"encoding/json"
	"fmt"
	"net"
	"strings"
	"sync"
	"time"
	"unsafe"

	box "github.com/sagernet/sing-box"
	M "github.com/sagernet/sing/common/metadata"
	N "github.com/sagernet/sing/common/network"
	xnet "github.com/xtls/xray-core/common/net"
	"github.com/xtls/xray-core/common/session"
	xcore "github.com/xtls/xray-core/core"
)

// A probe run of one engine group (engine_measure_batch): its events, read with engine_measure_next.
type batch struct {
	events chan string
	cancel context.CancelFunc
}

var batches = map[int64]*batch{} // under mu; handles share `next` with running instances

func event(v map[string]any) string {
	b, _ := json.Marshal(v)
	return string(b)
}

// engine_measure_batch starts one outbound-only instance (kind 1 = Xray, 2 = sing-box) and probes each
// comma-separated tag through it, concurrency at a time, in the background; it returns a handle at once. Read
// the events with engine_measure_next, one JSON object each: {"started":true} or {"started":false,"error":…}
// once the instance is up or failed, then per tag {"tag":…,"begin":true} as its probe starts and {"tag":…,"ms":…}
// or {"tag":…,"error":…} as it lands, then
// {"done":true}. A probe gets warmMs for its warm-up request (connect and handshakes included) and followMs for each
// of two follow-ups (realDelay). label names the group in sing-box's log lines.
//
//export engine_measure_batch
func engine_measure_batch(kind C.int, cfg *C.char, n C.int, tags *C.char, url *C.char, concurrency, warmMs, followMs C.int, label *C.char) C.longlong {
	data := C.GoBytes(unsafe.Pointer(cfg), n)
	list := strings.Split(C.GoString(tags), ",")
	target, lbl := C.GoString(url), C.GoString(label)
	warm, follow := time.Duration(warmMs)*time.Millisecond, time.Duration(followMs)*time.Millisecond
	ctx, cancel := context.WithCancel(context.Background())
	// room for every event: the producers never block, even when the reader gave up on a hung start
	b := &batch{events: make(chan string, 2*len(list)+2), cancel: cancel}
	mu.Lock()
	h := next
	next++
	batches[h] = b
	mu.Unlock()
	go func() {
		defer close(b.events)
		defer func() { b.events <- event(map[string]any{"done": true}) }()
		dialer, closer, err := startBatch(int(kind), data, lbl)
		fillStdio()
		if err != nil {
			b.events <- event(map[string]any{"started": false, "error": err.Error()})
			return
		}
		defer func() { closer(); fillStdio() }()
		b.events <- event(map[string]any{"started": true})
		sem := make(chan struct{}, max(int(concurrency), 1))
		var wg sync.WaitGroup
		for _, tag := range list {
			select {
			case sem <- struct{}{}:
			case <-ctx.Done():
			}
			if ctx.Err() != nil {
				break
			}
			wg.Add(1)
			go func() {
				defer func() { <-sem; wg.Done() }()
				b.events <- event(map[string]any{"tag": tag, "begin": true})
				dial, why, err := dialer(tag)
				var d time.Duration
				if err == nil {
					d, err = realDelay(ctx, dial, target, warm, follow)
					if w := why(); err != nil && w != nil {
						err = w
					}
				}
				if err != nil {
					b.events <- event(map[string]any{"tag": tag, "error": err.Error()})
				} else {
					b.events <- event(map[string]any{"tag": tag, "ms": max(d.Milliseconds(), 1)})
				}
			}()
		}
		wg.Wait()
	}()
	return C.longlong(h)
}

type dialFunc = func(ctx context.Context, addr string) (net.Conn, error)

// startBatch starts the group's instance; dialer(tag) dials through one of its outbounds or endpoints, and its why()
// is the outbound's own error for a failed probe where the engine hides it (else nil).
func startBatch(kind int, data []byte, label string) (dialer func(tag string) (dialFunc, func() error, error), closer func(), err error) {
	switch kind {
	case kindXray:
		inst, err := startXray(data, true)
		if err == nil {
			mu.Lock()
			xrayProbes[inst] = true
			mu.Unlock()
		}
		restoreXrayLog()
		if err != nil {
			return nil, nil, err
		}
		return func(tag string) (dialFunc, func() error, error) {
				why := &xrayErr{}
				return func(ctx context.Context, addr string) (net.Conn, error) {
					dest, err := xnet.ParseDestination("tcp:" + addr)
					if err != nil {
						return nil, err
					}
					// the dispatcher routes it to that outbound, ahead of any routing
					ctx = session.TrackedConnectionError(session.SetForcedOutboundTagToContext(ctx, tag), why)
					return xcore.Dial(ctx, inst, dest)
				}, why.get, nil
			}, func() {
				mu.Lock()
				delete(xrayProbes, inst)
				mu.Unlock()
				restoreXrayLog()
				inst.Close()
			}, nil
	case kindSingBox:
		path, logged, err := labelled(label)
		if err != nil {
			return nil, nil, err
		}
		b, err := startSingBox(data, path)
		if err != nil {
			logged()
			return nil, nil, err
		}
		return func(tag string) (dialFunc, func() error, error) {
			d, err := singBoxDialer(b, tag)
			return d, func() error { return nil }, err
		}, func() { b.Close(); logged() }, nil
	}
	return nil, nil, fmt.Errorf("unknown engine kind %d", kind)
}

// xrayErr keeps the first outbound error Xray reports for a probe: its pipe connection only reads "closed pipe".
// shortcut: XHTTP dials lazily and logs its own failure at Info only, so an XHTTP probe still reads "closed pipe";
// upgrade if Xray ever submits transport errors to the originator.
type xrayErr struct {
	mu  sync.Mutex
	err error
}

func (e *xrayErr) SubmitError(err error) {
	e.mu.Lock()
	defer e.mu.Unlock()
	if e.err == nil {
		e.err = err
	}
}

func (e *xrayErr) get() error {
	e.mu.Lock()
	defer e.mu.Unlock()
	return e.err
}

// singBoxDialer dials through the outbound or endpoint (WireGuard, OpenVPN…) tagged tag.
func singBoxDialer(b *box.Box, tag string) (dialFunc, error) {
	var d N.Dialer
	if o, ok := b.Outbound().Outbound(tag); ok {
		d = o
	} else if e, ok := b.Endpoint().Get(tag); ok {
		d = e
	} else {
		return nil, fmt.Errorf("no outbound or endpoint tagged %s", tag)
	}
	return func(ctx context.Context, addr string) (net.Conn, error) {
		return d.DialContext(ctx, "tcp", M.ParseSocksaddr(addr))
	}, nil
}

// engine_measure_next returns the batch's next event (a malloc'd JSON string: free it with engine_free), waiting
// up to waitMs; "" when none came in time. After {"done":true} the handle is gone (an unknown one reads as done).
//
//export engine_measure_next
func engine_measure_next(h C.longlong, waitMs C.int) *C.char {
	mu.Lock()
	b, ok := batches[int64(h)]
	mu.Unlock()
	if !ok {
		return C.CString(event(map[string]any{"done": true}))
	}
	select {
	case e, open := <-b.events:
		if !open || strings.Contains(e, `"done"`) {
			mu.Lock()
			delete(batches, int64(h))
			mu.Unlock()
			b.cancel()
			if !open {
				e = event(map[string]any{"done": true})
			}
		}
		return C.CString(e)
	case <-time.After(time.Duration(waitMs) * time.Millisecond):
		return C.CString("")
	}
}

// engine_measure_cancel stops a batch: probes in flight end with an error, none start, and the instance closes
// once its start returns (a start can't be interrupted). The handle is forgotten; its events are dropped.
//
//export engine_measure_cancel
func engine_measure_cancel(h C.longlong) {
	mu.Lock()
	b, ok := batches[int64(h)]
	delete(batches, int64(h))
	mu.Unlock()
	if ok {
		b.cancel()
	}
}
