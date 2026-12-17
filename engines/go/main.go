// foxy-engine (.dll / .so): Xray-core, sing-box and amneziawg-go in one Go runtime, driven over a tiny C ABI.
// Loaded in-process by foxy-service (tunnels) and foxy-probe (latency tests).
package main

/*
#include <stdlib.h>
*/
import "C"

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net"
	"net/http"
	"os"
	"strings"
	"sync"
	"time"
	"unsafe"

	box "github.com/sagernet/sing-box"
	"github.com/sagernet/sing-box/include"
	"github.com/sagernet/sing-box/option"
	sjson "github.com/sagernet/sing/common/json"
	M "github.com/sagernet/sing/common/metadata"
	N "github.com/sagernet/sing/common/network"
	applog "github.com/xtls/xray-core/app/log"
	xlog "github.com/xtls/xray-core/common/log"
	xnet "github.com/xtls/xray-core/common/net"
	xcore "github.com/xtls/xray-core/core"
	_ "github.com/xtls/xray-core/main/distro/all"
)

type instance interface{ Close() error }

const (
	kindXray    = 1
	kindSingBox = 2
)

var (
	mu      sync.Mutex
	next    int64 = 1
	running       = map[int64]instance{}
	// by OS thread: an exported call runs on its caller's thread, which then asks engine_last_error, so parallel
	// calls (latency probes) each read their own error
	lastErr = map[int]string{}
)

func fail(err error) C.longlong {
	mu.Lock()
	lastErr[tid()] = err.Error()
	mu.Unlock()
	return -1
}

func keep(i instance) C.longlong {
	mu.Lock()
	defer mu.Unlock()
	h := next
	next++
	running[h] = i
	return C.longlong(h)
}

// Both engines log to stderr, which the service and foxy-probe send to the logs folder; stdout is foxy-probe's frame
// channel, so nothing may write there. Xray's console log goes to stdout by default: it goes to stderr instead (this
// init runs after Xray's own). A probe (latency test) comes from core with its log off; it logs warnings and errors,
// so a failed test shows why.
func init() {
	applog.RegisterHandlerCreator(applog.LogType_Console, func(applog.LogType, applog.HandlerCreatorOptions) (xlog.Handler, error) {
		return xlog.NewLogger(xlog.CreateStderrLogWriter()), nil
	})
}

// syncAssetEnv copies XRAY_LOCATION_ASSET from the C environment into Go's. On Linux a c-shared Go runtime keeps
// the environment the process started with, so the service's setenv at startup never reaches Xray's lookup.
func syncAssetEnv() {
	name := C.CString("XRAY_LOCATION_ASSET")
	defer C.free(unsafe.Pointer(name))
	if v := C.getenv(name); v != nil {
		os.Setenv("XRAY_LOCATION_ASSET", C.GoString(v))
	}
}

func startXray(data []byte, probe bool) (*xcore.Instance, error) {
	syncAssetEnv()
	var cfg map[string]any
	if err := json.Unmarshal(data, &cfg); err == nil {
		l, _ := cfg["log"].(map[string]any)
		if l == nil {
			l = map[string]any{}
		}
		if probe {
			l["loglevel"] = "warning"
		}
		delete(l, "error")
		// one access line per connection is a disk write each: only at info/debug (battery, privacy)
		if lv, _ := l["loglevel"].(string); lv == "debug" || lv == "info" {
			delete(l, "access")
		} else {
			l["access"] = "none"
		}
		cfg["log"] = l
		if b, err := json.Marshal(cfg); err == nil {
			data = b
		}
	}
	return xcore.StartInstance("json", data)
}

// Xray probe instances running now (engine_measure_batch), for restoreXrayLog.
var xrayProbes = map[*xcore.Instance]bool{}

// restoreXrayLog hands Xray's log to a running tunnel, else to a running probe: Xray has one process-wide log
// handler, the last instance started takes it and a closed one drops every line, so a finished latency probe
// silenced the tunnel's log and the other probes'. Limitation: Xray probe lines can't say which probe wrote them.
func restoreXrayLog() {
	mu.Lock()
	defer mu.Unlock()
	var live []*xcore.Instance
	for _, i := range running {
		if x, ok := i.(*xcore.Instance); ok {
			live = append(live, x)
		}
	}
	for x := range xrayProbes {
		live = append(live, x)
	}
	for _, x := range live {
		if h, ok := x.GetFeature((*applog.Instance)(nil)).(*applog.Instance); ok {
			xlog.RegisterHandler(h)
			return
		}
	}
}

// startSingBox: probeLog, when set, is a probe's log path (labelled); its warnings and errors go there.
func startSingBox(data []byte, probeLog string) (*box.Box, error) {
	ctx := platformContext(include.Context(context.Background()))
	opts, err := sjson.UnmarshalExtendedContext[option.Options](ctx, data)
	if err != nil {
		return nil, err
	}
	for _, o := range opts.Outbounds {
		if o.Type == "naive" {
			if err := naiveLibrary(); err != nil {
				return nil, fmt.Errorf("NaiveProxy: %w", err)
			}
		}
	}
	if opts.Log == nil {
		opts.Log = &option.LogOptions{}
	}
	// with a platform interface sing-box discards an unset output
	opts.Log.Output = "stderr"
	opts.Log.DisableColor = true
	if probeLog != "" {
		opts.Log = &option.LogOptions{Level: "warn", Output: probeLog}
	}
	b, err := box.New(box.Options{Context: ctx, Options: opts})
	if err != nil {
		return nil, err
	}
	if err := b.Start(); err != nil {
		b.Close()
		return nil, err
	}
	return b, nil
}

// engine_start: kind 1 = Xray, 2 = sing-box. Returns a handle > 0, or -1 (see engine_last_error).
//
//export engine_start
func engine_start(kind C.int, cfg *C.char, n C.int) C.longlong {
	defer fillStdio() // a failed start closes its endpoints too
	data := C.GoBytes(unsafe.Pointer(cfg), n)
	switch kind {
	case kindXray:
		inst, err := startXray(data, false)
		if err != nil {
			return fail(err)
		}
		return keep(inst)
	case kindSingBox:
		b, err := startSingBox(data, "")
		if err != nil {
			return fail(err)
		}
		return keep(b)
	}
	return fail(fmt.Errorf("unknown engine kind %d", kind))
}

//export engine_stop
func engine_stop(h C.longlong) C.int {
	mu.Lock()
	i, ok := running[int64(h)]
	delete(running, int64(h))
	mu.Unlock()
	if !ok {
		return -1
	}
	err := i.Close()
	fillStdio()
	if err != nil {
		fail(err)
		return -1
	}
	return 0
}

// realDelay times GETs to target over dial: a warm-up request (DNS, proxy and TLS handshakes), then follow-ups on
// the same kept-alive proxied connection, which time the round trip through the server. warm bounds the warm-up
// and follow each follow-up; a follow-up that fails or runs out leaves the warm-up's time.
func realDelay(ctx context.Context, dial func(ctx context.Context, addr string) (net.Conn, error), target string, warm, follow time.Duration) (time.Duration, error) {
	transport := &http.Transport{
		DialContext:         func(ctx context.Context, _, addr string) (net.Conn, error) { return dial(ctx, addr) },
		MaxIdleConnsPerHost: 1,
	}
	defer transport.CloseIdleConnections()
	client := &http.Client{
		Transport:     transport,
		CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse },
	}
	get := func(ctx context.Context) (time.Duration, error) {
		req, err := http.NewRequestWithContext(ctx, http.MethodGet, target, nil)
		if err != nil {
			return 0, err
		}
		t := time.Now()
		resp, err := client.Do(req)
		if err != nil {
			return 0, err
		}
		d := time.Since(t)
		// drained, so the connection goes back to the pool for the next request
		io.Copy(io.Discard, io.LimitReader(resp.Body, 64<<10))
		resp.Body.Close()
		return d, nil
	}
	wctx, done := context.WithTimeout(ctx, warm)
	defer done()
	w, err := get(wctx)
	// sing-box endpoints (WireGuard, OpenVPN) come up in the background after the box starts: wait for them
	// within the same deadline instead of failing the first request
	for err != nil && strings.Contains(err.Error(), "not ready") && wctx.Err() == nil {
		time.Sleep(100 * time.Millisecond)
		w, err = get(wctx)
	}
	if err != nil {
		return 0, err
	}
	var fs []time.Duration
	for range 2 {
		fctx, done := context.WithTimeout(ctx, follow)
		d, err := get(fctx)
		done()
		if err != nil {
			break
		}
		fs = append(fs, d)
	}
	return pickDelay(w, fs), nil
}

// engine_probe sends one HTTP GET to url through a running instance's exit, to tell a tunnel that carries traffic
// from one that only started: sing-box through the outbound or endpoint tagged tag, Xray through its default
// (first) outbound. Returns the time in ms, or -1 (see engine_last_error). Nothing is started or stopped.
//
//export engine_probe
func engine_probe(h C.longlong, tag *C.char, url *C.char, timeoutMs C.int) C.longlong {
	mu.Lock()
	i, ok := running[int64(h)]
	mu.Unlock()
	if !ok {
		return fail(fmt.Errorf("no instance %d", int64(h)))
	}
	var dial func(ctx context.Context, addr string) (net.Conn, error)
	switch inst := i.(type) {
	case *xcore.Instance:
		dial = func(ctx context.Context, addr string) (net.Conn, error) {
			dest, err := xnet.ParseDestination("tcp:" + addr)
			if err != nil {
				return nil, err
			}
			return xcore.Dial(ctx, inst, dest)
		}
	case *box.Box:
		t := C.GoString(tag)
		var d N.Dialer
		if out, ok := inst.Outbound().Outbound(t); ok {
			d = out
		} else if ep, ok := inst.Endpoint().Get(t); ok {
			d = ep
		} else {
			return fail(fmt.Errorf("no outbound or endpoint tagged %s", t))
		}
		dial = func(ctx context.Context, addr string) (net.Conn, error) {
			return d.DialContext(ctx, "tcp", M.ParseSocksaddr(addr))
		}
	default:
		return fail(fmt.Errorf("instance %d isn't Xray or sing-box", int64(h)))
	}
	ctx, cancel := context.WithTimeout(context.Background(), time.Duration(timeoutMs)*time.Millisecond)
	defer cancel()
	transport := &http.Transport{DialContext: func(ctx context.Context, _, addr string) (net.Conn, error) { return dial(ctx, addr) }}
	defer transport.CloseIdleConnections()
	client := &http.Client{Transport: transport, CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, C.GoString(url), nil)
	if err != nil {
		return fail(err)
	}
	t := time.Now()
	resp, err := client.Do(req)
	if err != nil {
		return fail(err)
	}
	resp.Body.Close()
	return C.longlong(max(time.Since(t).Milliseconds(), 1))
}

// engine_last_error returns a malloc'd string; free it with engine_free.
//
//export engine_last_error
func engine_last_error() *C.char {
	mu.Lock()
	defer mu.Unlock()
	e := lastErr[tid()]
	delete(lastErr, tid())
	return C.CString(e)
}

//export engine_free
func engine_free(p *C.char) { C.free(unsafe.Pointer(p)) }

func main() {}
