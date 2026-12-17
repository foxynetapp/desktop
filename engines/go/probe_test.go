package main

import (
	"context"
	"fmt"
	"net"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"
)

const testUUID = "00000000-0000-4000-8000-000000000001"

func freePort(t *testing.T) int {
	l, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer l.Close()
	return l.Addr().(*net.TCPAddr).Port
}

// A VLESS outbound to xhttp.test (pinned) over network: XHTTP or raw TCP.
func vlessOut(tag, network string, port int) string {
	return fmt.Sprintf(`{"tag":%q,"protocol":"vless","settings":{"vnext":[{"address":"xhttp.test","port":%d,"users":[{"id":%q,"encryption":"none"}]}]},`+
		`"streamSettings":{"network":%q,"sockopt":{"domainStrategy":"UseIP"},"xhttpSettings":{"path":"/x","mode":"auto","extra":{"xPaddingBytes":"100-1000"}}}}`,
		tag, port, testUUID, network)
}

// probe runs one Xray probe batch's dial for tag, as engine_measure_batch does.
func probe(t *testing.T, cfg, tag, url string) (time.Duration, error) {
	dialer, closer, err := startBatch(kindXray, []byte(cfg), "test")
	if err != nil {
		t.Fatal(err)
	}
	defer closer()
	dial, why, err := dialer(tag)
	if err != nil {
		t.Fatal(err)
	}
	d, err := realDelay(context.Background(), dial, url, 3*time.Second, time.Second)
	if w := why(); err != nil && w != nil {
		err = w
	}
	return d, err
}

// A probe reaches a server through a pinned host name on every transport, as a "test all" probes it.
func TestXrayProbeThroughEveryTransport(t *testing.T) {
	target := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) { w.WriteHeader(http.StatusNoContent) }))
	defer target.Close()
	for _, network := range []string{"raw", "xhttp", "ws", "grpc", "httpupgrade"} {
		port := freePort(t)
		srv, err := startXray([]byte(fmt.Sprintf(`{"log":{"loglevel":"none"},"inbounds":[{"listen":"127.0.0.1","port":%d,"protocol":"vless",`+
			`"settings":{"clients":[{"id":%q}],"decryption":"none"},"streamSettings":{"network":%q,"xhttpSettings":{"path":"/x","mode":"auto"}}}],`+
			`"outbounds":[{"protocol":"freedom","settings":{"finalRules":[{"action":"allow","ip":["127.0.0.1"]}]}}]}`, port, testUUID, network)), false)
		if err != nil {
			t.Fatal(err)
		}
		cfg := `{"dns":{"hosts":{"xhttp.test":["127.0.0.1"]}},"outbounds":[` + vlessOut("p-1", network, port) + `]}`
		if _, err := probe(t, cfg, "p-1", target.URL+"/generate_204"); err != nil {
			t.Errorf("probe through %s: %v", network, err)
		}
		srv.Close()
	}
}

// A failed probe says why (Xray's outbound error), not the pipe's "closed pipe". XHTTP keeps its own reason (it
// logs it at Info): a dial on any other transport is what reaches the outbound.
func TestXrayProbeErrorSaysWhy(t *testing.T) {
	cfg := `{"dns":{"hosts":{"xhttp.test":["127.0.0.1"]}},"outbounds":[` + vlessOut("p-1", "raw", freePort(t)) + `]}`
	_, err := probe(t, cfg, "p-1", "http://127.0.0.1:9/generate_204")
	if err == nil {
		t.Fatal("probe to a closed port succeeded")
	}
	if strings.Contains(err.Error(), "closed pipe") || !strings.Contains(err.Error(), "outbound") {
		t.Fatalf("error doesn't say why: %v", err)
	}
}
