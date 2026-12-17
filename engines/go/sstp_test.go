package main

import (
	"bufio"
	"bytes"
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/hmac"
	"crypto/rand"
	"crypto/sha256"
	"crypto/tls"
	"crypto/x509"
	"crypto/x509/pkix"
	"encoding/binary"
	"io"
	"math/big"
	"net"
	"net/netip"
	"strings"
	"testing"
	"time"
)

func testCert(t *testing.T) (tls.Certificate, *x509.CertPool) {
	return testCertUntil(t, time.Now().Add(time.Hour))
}

func testCertUntil(t *testing.T, notAfter time.Time) (tls.Certificate, *x509.CertPool) {
	k, _ := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	tpl := &x509.Certificate{SerialNumber: big.NewInt(1), Subject: pkix.Name{CommonName: "vpn.test"}, DNSNames: []string{"vpn.test"},
		NotBefore: notAfter.Add(-2 * time.Hour), NotAfter: notAfter}
	der, err := x509.CreateCertificate(rand.Reader, tpl, tpl, &k.PublicKey, k)
	if err != nil {
		t.Fatal(err)
	}
	c, _ := x509.ParseCertificate(der)
	pool := x509.NewCertPool()
	pool.AddCert(c)
	return tls.Certificate{Certificate: [][]byte{der}, PrivateKey: k}, pool
}

// fakeSSTP is a scripted server: one call, MS-CHAPv2 for user/pass, 10.0.0.2 with two DNS servers.
type fakeSSTP struct {
	t    *testing.T
	c    *tls.Conn
	r    *bufio.Reader
	der  []byte
	pass string
}

func (f *fakeSSTP) send(control bool, body []byte) {
	b := []byte{0x10, 0, 0, 0}
	if control {
		b[1] = 1
	}
	binary.BigEndian.PutUint16(b[2:], uint16(4+len(body)))
	f.c.Write(append(b, body...))
}

func (f *fakeSSTP) recv() (bool, []byte) {
	var h [4]byte
	if _, err := io.ReadFull(f.r, h[:]); err != nil {
		f.t.Errorf("server read: %v", err)
		return false, nil
	}
	b := make([]byte, int(binary.BigEndian.Uint16(h[2:])&0xFFF)-4)
	io.ReadFull(f.r, b)
	return h[1] == 1, b
}

func pppPkt(proto uint16, code, id byte, data []byte) []byte {
	b := []byte{0xFF, 3, byte(proto >> 8), byte(proto), code, id, 0, 0}
	binary.BigEndian.PutUint16(b[6:], uint16(4+len(data)))
	return append(b, data...)
}

// recvPPP returns the next PPP control packet (protocol, code, id, data).
func (f *fakeSSTP) recvPPP() (uint16, byte, byte, []byte) {
	for {
		ctl, b := f.recv()
		if b == nil {
			return 0, 0, 0, nil
		}
		if ctl || len(b) < 8 {
			continue
		}
		return binary.BigEndian.Uint16(b[2:]), b[4], b[5], b[8:]
	}
}

func (f *fakeSSTP) run(nonce []byte, done chan<- []byte) {
	req, _ := f.r.ReadString('\n')
	if !strings.HasPrefix(req, "SSTP_DUPLEX_POST /sra_{BA195980-CD49-458b-9E23-C84EE0ADCD75}/ ") {
		f.t.Errorf("request line %q", req)
	}
	for l, _ := f.r.ReadString('\n'); strings.TrimSpace(l) != ""; l, _ = f.r.ReadString('\n') {
	}
	io.WriteString(f.c, "HTTP/1.1 200\r\nContent-Length: 18446744073709551615\r\n\r\n")
	if ctl, b := f.recv(); !ctl || binary.BigEndian.Uint16(b) != sstpConnectRequest {
		f.t.Errorf("want Call Connect Request, got %x", b)
	}
	f.send(true, sstpControl(sstpConnectAck, sstpAttr(4, append([]byte{0, 0, 0, 3}, nonce...))))
	// LCP: ours asks for MS-CHAPv2; ack theirs
	f.send(false, pppPkt(protoLCP, cConfReq, 1, []byte{1, 4, 5, 0xdc, 3, 5, 0xc2, 0x23, 0x81, 5, 6, 1, 2, 3, 4}))
	auth := bytes.Repeat([]byte{0x42}, 16)
	var peer, nt []byte
	var ipcpAcked, lcpAck bool
	for peer == nil || !ipcpAcked {
		proto, code, id, data := f.recvPPP()
		switch {
		case data == nil && proto == 0:
			return
		case proto == protoLCP && code == cConfReq:
			f.send(false, pppPkt(protoLCP, cConfAck, id, data))
		case proto == protoLCP && code == cConfAck:
			lcpAck = true
			f.send(false, pppPkt(protoCHAP, 1, 7, append(append([]byte{16}, auth...), "srv"...)))
		case proto == protoCHAP && code == 2:
			v := data[1 : 1+data[0]]
			peer, nt = v[:16], v[24:48]
			if want := ntResponse(auth, peer, "alice", f.pass); !bytes.Equal(nt, want) {
				f.send(false, pppPkt(protoCHAP, 4, id, []byte("E=691 R=0")))
				return
			}
			f.send(false, pppPkt(protoCHAP, 3, id, []byte(authenticatorResponse(f.pass, nt, peer, auth, "alice")+" M=ok")))
			f.send(false, pppPkt(protoIPCP, cConfReq, 1, []byte{3, 6, 10, 0, 0, 1}))
			f.send(false, pppPkt(0x8057, cConfReq, 1, []byte{1, 10, 0, 0, 0, 0, 0, 0, 0, 1})) // IPv6CP: must be rejected
		case proto == protoIPCP && code == cConfReq:
			if bytes.Contains(data, []byte{3, 6, 0, 0, 0, 0}) {
				f.send(false, pppPkt(protoIPCP, cConfNak, id, []byte{3, 6, 10, 0, 0, 2, 129, 6, 1, 1, 1, 1, 131, 6, 8, 8, 8, 8}))
			} else {
				f.send(false, pppPkt(protoIPCP, cConfAck, id, data))
				ipcpAcked = true
			}
		}
	}
	_ = lcpAck
	// Call Connected with a crypto binding we can check: server HLAK = its send key then receive key.
	ctl, b := f.recv()
	if !ctl || binary.BigEndian.Uint16(b) != sstpConnected {
		f.t.Errorf("want Call Connected, got %x", b)
		return
	}
	s, r := mppeKeys(f.pass, nt) // client's keys; the server's send key is the client's receive key
	hlak := append(append([]byte{}, r...), s...)
	v := b[8:]
	if v[3] != 2 || !bytes.Equal(v[4:36], nonce) {
		f.t.Errorf("binding hash/nonce %x", v[:36])
	}
	ch := sha256.Sum256(f.der)
	if !bytes.Equal(v[36:68], ch[:]) {
		f.t.Errorf("certificate hash")
	}
	mac := append([]byte{}, v[68:100]...)
	msg := append([]byte{0x10, 1, 0, byte(4 + len(b))}, b...)
	copy(msg[len(msg)-32:], make([]byte, 32))
	km := hmac.New(sha256.New, hlak)
	km.Write(append([]byte("SSTP inner method derived CMK"), 32, 0, 1))
	mm := hmac.New(sha256.New, km.Sum(nil))
	mm.Write(msg)
	if !hmac.Equal(mac, mm.Sum(nil)) {
		f.t.Errorf("compound MAC")
	}
	// data: the client's IP packet arrives as PPP protocol 0x0021
	for {
		ctl, b := f.recv()
		if b == nil {
			return
		}
		if !ctl && len(b) > 4 && binary.BigEndian.Uint16(b[2:]) == protoIP {
			done <- b[4:]
			f.send(false, append([]byte{0xFF, 3, 0, 0x21}, "pong"...))
			return
		}
	}
}

func TestSSTPEndToEnd(t *testing.T) {
	cert, pool := testCert(t)
	sstpRoots = pool
	defer func() { sstpRoots = nil }()
	cl, sv := net.Pipe()
	srv := tls.Server(sv, &tls.Config{Certificates: []tls.Certificate{cert}})
	nonce := bytes.Repeat([]byte{9}, 32)
	got := make(chan []byte, 1)
	f := &fakeSSTP{t: t, c: srv, r: bufio.NewReader(srv), der: cert.Certificate[0], pass: "s3cret"}
	go f.run(nonce, got)
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	link, res, err := dialSSTP(ctx, func(context.Context) (net.Conn, error) { return cl, nil }, "vpn.test", "alice", "s3cret", "mschapv2")
	if err != nil {
		t.Fatal(err)
	}
	if res.Addr != netip.MustParseAddr("10.0.0.2") || len(res.DNS) != 2 || res.DNS[1] != netip.MustParseAddr("8.8.8.8") {
		t.Fatalf("result %+v", res)
	}
	in := make(chan []byte, 1)
	link.ppp.start(func(p []byte) { in <- append([]byte{}, p...) })
	link.ppp.sendIP([]byte("ping"))
	select {
	case p := <-got:
		if string(p) != "ping" {
			t.Fatalf("server got %q", p)
		}
	case <-ctx.Done():
		t.Fatal("no data at the server")
	}
	select {
	case p := <-in:
		if string(p) != "pong" {
			t.Fatalf("client got %q", p)
		}
	case <-ctx.Done():
		t.Fatal("no data at the client")
	}
}

func TestSSTPWrongPassword(t *testing.T) {
	cert, pool := testCert(t)
	sstpRoots = pool
	defer func() { sstpRoots = nil }()
	cl, sv := net.Pipe()
	srv := tls.Server(sv, &tls.Config{Certificates: []tls.Certificate{cert}})
	f := &fakeSSTP{t: t, c: srv, r: bufio.NewReader(srv), der: cert.Certificate[0], pass: "right"}
	go f.run(bytes.Repeat([]byte{1}, 32), make(chan []byte, 1))
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	_, _, err := dialSSTP(ctx, func(context.Context) (net.Conn, error) { return cl, nil }, "vpn.test", "alice", "wrong", "mschapv2")
	if err == nil || !strings.Contains(err.Error(), "refused the username or password") {
		t.Fatalf("err %v", err)
	}
}

// Every certificate the client refuses is reported as a certificate failure, whatever the reason.
func TestSSTPNamesEveryRefusedCert(t *testing.T) {
	for _, c := range []struct {
		name, host string
		notAfter   time.Time
		trusted    bool
	}{
		{"untrusted", "vpn.test", time.Now().Add(time.Hour), false},
		{"expired", "vpn.test", time.Now().Add(-time.Hour), true},
		{"other host", "other.test", time.Now().Add(time.Hour), true},
	} {
		cert, pool := testCertUntil(t, c.notAfter)
		if c.trusted {
			sstpRoots = pool
		}
		cl, sv := net.Pipe()
		srv := tls.Server(sv, &tls.Config{Certificates: []tls.Certificate{cert}})
		go srv.Handshake()
		ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
		_, _, err := dialSSTP(ctx, func(context.Context) (net.Conn, error) { return cl, nil }, c.host, "a", "b", "mschapv2")
		cancel()
		sstpRoots = nil
		if err == nil || !strings.HasPrefix(err.Error(), "server certificate: ") {
			t.Errorf("%s: %v", c.name, err)
		}
	}
}
