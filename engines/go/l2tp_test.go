package main

import (
	"bytes"
	"context"
	"encoding/binary"
	"net"
	"net/netip"
	"testing"
	"time"
)

// fakeLNS answers one tunnel and session, then PPP with PAP for alice/pw and 10.1.0.2.
type fakeLNS struct {
	t      *testing.T
	c      net.Conn
	ns, nr uint16
	peer   struct{ tid, sid uint16 }
}

func (f *fakeLNS) read() (ctrl bool, typ uint16, avps map[uint16][]byte, data []byte) {
	buf := make([]byte, 4096)
	n, err := f.c.Read(buf)
	if err != nil {
		return
	}
	b := buf[:n]
	flags := binary.BigEndian.Uint16(b)
	if flags&0x8000 == 0 {
		return false, 0, nil, b[6:]
	}
	avps = map[uint16][]byte{}
	ns := binary.BigEndian.Uint16(b[8:])
	if len(b) > 12 && ns == f.nr {
		f.nr++
	}
	for a := b[12:]; len(a) >= 6; {
		ln := int(binary.BigEndian.Uint16(a) & 0x3FF)
		avps[binary.BigEndian.Uint16(a[4:])] = a[6:ln]
		a = a[ln:]
	}
	if t, ok := avps[avpMessageType]; ok {
		typ = binary.BigEndian.Uint16(t)
	}
	return true, typ, avps, nil
}

func (f *fakeLNS) sendCtl(sid uint16, typ uint16, avps ...[]byte) {
	b := make([]byte, 12)
	binary.BigEndian.PutUint16(b, 0xC802)
	binary.BigEndian.PutUint16(b[4:], f.peer.tid)
	binary.BigEndian.PutUint16(b[6:], sid)
	binary.BigEndian.PutUint16(b[8:], f.ns)
	binary.BigEndian.PutUint16(b[10:], f.nr)
	if typ != 0 {
		f.ns++
		b = append(b, avp(avpMessageType, u16(typ))...)
		for _, a := range avps {
			b = append(b, a...)
		}
	}
	binary.BigEndian.PutUint16(b[2:], uint16(len(b)))
	f.c.Write(b)
}

func (f *fakeLNS) sendPPP(frame []byte) {
	h := []byte{0, 2, 0, 0, 0, 0}
	binary.BigEndian.PutUint16(h[2:], f.peer.tid)
	binary.BigEndian.PutUint16(h[4:], f.peer.sid)
	f.c.Write(append(h, frame...))
}

func (f *fakeLNS) run(got chan<- []byte) {
	for {
		ctl, typ, avps, data := f.read()
		if !ctl && data == nil {
			return
		}
		switch {
		case ctl && typ == l2tpSCCRQ:
			f.peer.tid = binary.BigEndian.Uint16(avps[avpTunnelID])
			f.sendCtl(0, l2tpSCCRP, avp(avpProtocolVer, []byte{1, 0}), avp(avpTunnelID, u16(77)), avp(avpHostName, []byte("lns")))
		case ctl && typ == l2tpSCCCN:
			f.sendCtl(0, 0)
			f.sendCtl(0, l2tpHello) // must be acknowledged, not break the handshake
		case ctl && typ == l2tpICRQ:
			f.peer.sid = binary.BigEndian.Uint16(avps[avpSessionID])
			f.sendCtl(f.peer.sid, l2tpICRP, avp(avpSessionID, u16(88)))
		case ctl && typ == l2tpICCN:
			f.sendCtl(f.peer.sid, 0)
			f.sendPPP(pppPkt(protoLCP, cConfReq, 1, []byte{3, 4, 0xc0, 0x23, 5, 6, 9, 9, 9, 9}))
		case !ctl && len(data) >= 8:
			proto, code, id, body := binary.BigEndian.Uint16(data[2:]), data[4], data[5], data[8:]
			switch {
			case proto == protoLCP && code == cConfReq:
				f.sendPPP(pppPkt(protoLCP, cConfAck, id, body))
			case proto == protoPAP && code == 1:
				ok := bytes.Equal(body, append(append([]byte{5}, "alice"...), append([]byte{2}, "pw"...)...))
				f.sendPPP(pppPkt(protoPAP, map[bool]byte{true: 2, false: 3}[ok], id, []byte{0}))
				f.sendPPP(pppPkt(protoIPCP, cConfReq, 1, []byte{3, 6, 10, 1, 0, 1}))
			case proto == protoIPCP && code == cConfReq:
				if bytes.Contains(body, []byte{3, 6, 0, 0, 0, 0}) {
					f.sendPPP(pppPkt(protoIPCP, cConfNak, id, []byte{3, 6, 10, 1, 0, 2, 129, 6, 9, 9, 9, 9}))
				} else {
					f.sendPPP(pppPkt(protoIPCP, cConfAck, id, body))
				}
			case proto == protoIP:
				got <- data[4:]
				f.sendPPP(append([]byte{0xFF, 3, 0, 0x21}, "pong"...))
			}
		}
	}
}

func TestL2TPEndToEnd(t *testing.T) {
	cl, sv := dgramPair()
	got := make(chan []byte, 1)
	go (&fakeLNS{t: t, c: sv}).run(got)
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	l, res, err := dialL2TP(ctx, cl, "alice", "pw", "pap")
	if err != nil {
		t.Fatal(err)
	}
	if res.Addr != netip.MustParseAddr("10.1.0.2") || len(res.DNS) != 1 || l.peerTid != 77 || l.peerSid != 88 {
		t.Fatalf("result %+v tid %d sid %d", res, l.peerTid, l.peerSid)
	}
	in := make(chan []byte, 1)
	l.ppp.start(func(p []byte) { in <- append([]byte{}, p...) })
	l.ppp.sendIP([]byte("ping"))
	for _, c := range []chan []byte{got, in} {
		select {
		case p := <-c:
			if string(p) != "ping" && string(p) != "pong" {
				t.Fatalf("got %q", p)
			}
		case <-ctx.Done():
			t.Fatal("no data")
		}
	}
}

func TestL2TPWrongPassword(t *testing.T) {
	cl, sv := dgramPair()
	go (&fakeLNS{t: t, c: sv}).run(make(chan []byte, 1))
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	if _, _, err := dialL2TP(ctx, cl, "alice", "nope", "pap"); err == nil {
		t.Fatal("want an error")
	}
}

// dgramPair is a buffered in-memory datagram link (net.Pipe is unbuffered and would deadlock where a socket
// wouldn't).
type dgramConn struct {
	net.Conn
	in, out chan []byte
	closed  chan struct{}
}

func dgramPair() (*dgramConn, *dgramConn) {
	a, b, c := make(chan []byte, 64), make(chan []byte, 64), make(chan struct{})
	return &dgramConn{in: a, out: b, closed: c}, &dgramConn{in: b, out: a, closed: c}
}

func (d *dgramConn) Read(p []byte) (int, error) {
	select {
	case m := <-d.in:
		return copy(p, m), nil
	case <-d.closed:
		return 0, net.ErrClosed
	}
}

func (d *dgramConn) Write(p []byte) (int, error) {
	select {
	case d.out <- append([]byte{}, p...):
		return len(p), nil
	case <-d.closed:
		return 0, net.ErrClosed
	}
}

func (d *dgramConn) Close() error {
	defer func() { recover() }()
	close(d.closed)
	return nil
}
