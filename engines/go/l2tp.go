package main

// L2TPv2 client (RFC 2661) carrying the PPP client in ppp.go. The transport is a datagram conn whose payloads are
// the L2TP part of UDP 1701 datagrams: on Android, strongSwan's transport-mode ESP (libfoxyike) carries them to
// the server. One tunnel with one session; the control channel retransmits until acknowledged.

import (
	"context"
	"crypto/rand"
	"encoding/binary"
	"errors"
	"fmt"
	"net"
	"sync"
	"time"
)

const (
	l2tpSCCRQ = 1
	l2tpSCCRP = 2
	l2tpSCCCN = 3
	l2tpStop  = 4
	l2tpHello = 6
	l2tpICRQ  = 10
	l2tpICRP  = 11
	l2tpICCN  = 12
	l2tpCDN   = 14

	avpMessageType = 0
	avpResult      = 1
	avpProtocolVer = 2
	avpFraming     = 3
	avpHostName    = 7
	avpTunnelID    = 9
	avpWindow      = 10
	avpChallenge   = 11
	avpSessionID   = 14
	avpCallSerial  = 15
	avpFramingType = 19
	avpTxSpeed     = 24
)

type l2tpLink struct {
	conn     net.Conn
	wmu      sync.Mutex
	tid, sid uint16 // ours
	peerTid  uint16
	peerSid  uint16
	ns, nr   uint16
	ppp      *ppp
	ctrl     chan l2tpCtrl
	acked    chan uint16 // the peer's Nr: everything below it arrived
	done     chan struct{}
	once     sync.Once
}

type l2tpCtrl struct {
	ns, nr uint16
	typ    uint16
	avps   map[uint16][]byte
}

func avp(typ uint16, v []byte) []byte {
	b := make([]byte, 6+len(v))
	binary.BigEndian.PutUint16(b, 0x8000|uint16(6+len(v))) // mandatory
	binary.BigEndian.PutUint16(b[4:], typ)
	copy(b[6:], v)
	return b
}

func u16(v uint16) []byte { return []byte{byte(v >> 8), byte(v)} }
func u32(v uint32) []byte { b := make([]byte, 4); binary.BigEndian.PutUint32(b, v); return b }

func (l *l2tpLink) write(b []byte) error {
	l.wmu.Lock()
	defer l.wmu.Unlock()
	_, err := l.conn.Write(b)
	return err
}

// control builds a control message (or a ZLB ack when avps is empty and typ is 0) with the current Ns/Nr.
func (l *l2tpLink) control(typ uint16, avps ...[]byte) []byte {
	b := make([]byte, 12)
	binary.BigEndian.PutUint16(b, 0xC802) // T L S, version 2
	binary.BigEndian.PutUint16(b[4:], l.peerTid)
	binary.BigEndian.PutUint16(b[6:], l.peerSidFor(typ))
	if typ != 0 {
		b = append(b, avp(avpMessageType, u16(typ))...)
		for _, a := range avps {
			b = append(b, a...)
		}
	}
	binary.BigEndian.PutUint16(b[2:], uint16(len(b)))
	return b
}

func (l *l2tpLink) peerSidFor(typ uint16) uint16 {
	if typ == l2tpICCN || typ == l2tpCDN {
		return l.peerSid
	}
	return 0
}

// send transmits one control message reliably: it is retransmitted (1, 2, 4… s) until the peer's Nr passes it.
func (l *l2tpLink) send(ctx context.Context, typ uint16, avps ...[]byte) error {
	msg := l.control(typ, avps...)
	ns := l.ns
	binary.BigEndian.PutUint16(msg[8:], ns)
	binary.BigEndian.PutUint16(msg[10:], l.nr)
	l.ns++
	wait := time.Second
	for try := 0; try < 6; try++ {
		if err := l.write(msg); err != nil {
			return err
		}
		t := time.NewTimer(wait)
	waiting:
		for {
			select {
			case nr := <-l.acked:
				if int16(nr-ns) > 0 {
					t.Stop()
					return nil
				}
			case <-t.C:
				break waiting
			case <-ctx.Done():
				t.Stop()
				return ctx.Err()
			case <-l.done:
				t.Stop()
				return errors.New("the L2TP tunnel closed")
			}
		}
		wait *= 2
	}
	return errors.New("the L2TP server didn't answer")
}

func (l *l2tpLink) ack() {
	msg := l.control(0)
	binary.BigEndian.PutUint16(msg[8:], l.ns)
	binary.BigEndian.PutUint16(msg[10:], l.nr)
	l.write(msg)
}

func (l *l2tpLink) end(err error) {
	l.once.Do(func() {
		close(l.done)
		if l.ppp != nil {
			l.ppp.fail(err)
		}
	})
}

// readLoop parses everything the server sends: control messages go to the handshake (acked), data to PPP.
func (l *l2tpLink) readLoop() {
	buf := make([]byte, 65536)
	for {
		n, err := l.conn.Read(buf)
		if err != nil {
			l.end(fmt.Errorf("the L2TP transport closed: %w", err))
			return
		}
		b := buf[:n]
		if len(b) < 6 || b[1]&0x0F != 2 {
			continue
		}
		flags := binary.BigEndian.Uint16(b)
		off := 2
		if flags&0x4000 != 0 {
			off += 2
		}
		if len(b) < off+4 {
			continue
		}
		sid := binary.BigEndian.Uint16(b[off+2:])
		off += 4
		var ns, nr uint16
		if flags&0x0800 != 0 {
			if len(b) < off+4 {
				continue
			}
			ns, nr = binary.BigEndian.Uint16(b[off:]), binary.BigEndian.Uint16(b[off+2:])
			off += 4
		}
		if flags&0x0200 != 0 {
			if len(b) < off+2 {
				continue
			}
			off += 2 + int(binary.BigEndian.Uint16(b[off:]))
		}
		if off > len(b) {
			continue
		}
		if flags&0x8000 == 0 { // data
			if l.ppp != nil && sid == l.sid {
				l.ppp.input(append([]byte{}, b[off:]...))
			}
			continue
		}
		select {
		case l.acked <- nr:
		default:
		}
		if off == len(b) { // ZLB: only an acknowledgement
			continue
		}
		if ns != l.nr { // duplicate or out of order: re-ack, drop
			l.ack()
			continue
		}
		l.nr++
		c := l2tpCtrl{ns: ns, nr: nr, avps: map[uint16][]byte{}}
		for a := b[off:]; len(a) >= 6; {
			ln := int(binary.BigEndian.Uint16(a) & 0x03FF)
			if ln < 6 || ln > len(a) {
				break
			}
			if binary.BigEndian.Uint16(a[2:]) == 0 { // IETF AVPs only
				c.avps[binary.BigEndian.Uint16(a[4:])] = append([]byte{}, a[6:ln]...)
			}
			a = a[ln:]
		}
		if t, ok := c.avps[avpMessageType]; ok && len(t) == 2 {
			c.typ = binary.BigEndian.Uint16(t)
		}
		switch c.typ {
		case l2tpHello:
			l.ack()
		case l2tpStop:
			l.ack()
			l.end(errors.New("the L2TP server closed the tunnel"))
			return
		case l2tpCDN:
			l.ack()
			l.end(errors.New("the L2TP server closed the session"))
			return
		default:
			select {
			case l.ctrl <- c:
			default:
			}
		}
	}
}

func (l *l2tpLink) expect(ctx context.Context, typ uint16) (l2tpCtrl, error) {
	for {
		select {
		case c := <-l.ctrl:
			if c.typ == typ {
				return c, nil
			}
		case <-ctx.Done():
			return l2tpCtrl{}, fmt.Errorf("the L2TP server didn't answer (%w)", ctx.Err())
		case <-l.done:
			return l2tpCtrl{}, errors.New("the L2TP tunnel closed")
		}
	}
}

// dialL2TP sets up the tunnel and the session over conn, then negotiates PPP.
func dialL2TP(ctx context.Context, conn net.Conn, user, pass string, auth pppAuth) (*l2tpLink, pppResult, error) {
	var r [4]byte
	rand.Read(r[:])
	l := &l2tpLink{conn: conn, tid: binary.BigEndian.Uint16(r[:]) | 1, sid: binary.BigEndian.Uint16(r[2:]) | 1,
		ctrl: make(chan l2tpCtrl, 8), acked: make(chan uint16, 8), done: make(chan struct{})}
	go l.readLoop()
	fail := func(err error) (*l2tpLink, pppResult, error) { l.end(err); conn.Close(); return nil, pppResult{}, err }
	errs := make(chan error, 1)
	go func() {
		errs <- l.send(ctx, l2tpSCCRQ, avp(avpProtocolVer, []byte{1, 0}), avp(avpHostName, []byte("foxy")),
			avp(avpFraming, u32(3)), avp(avpTunnelID, u16(l.tid)), avp(avpWindow, u16(4)))
	}()
	c, err := l.expect(ctx, l2tpSCCRP)
	if err != nil {
		return fail(err)
	}
	if err := <-errs; err != nil {
		return fail(err)
	}
	if _, ch := c.avps[avpChallenge]; ch {
		return fail(errors.New("the L2TP server wants a tunnel secret, which isn't supported"))
	}
	t, ok := c.avps[avpTunnelID]
	if !ok || len(t) != 2 {
		return fail(errors.New("the L2TP server sent no tunnel ID"))
	}
	l.peerTid = binary.BigEndian.Uint16(t)
	if err := l.send(ctx, l2tpSCCCN); err != nil {
		return fail(err)
	}
	go func() { errs <- l.send(ctx, l2tpICRQ, avp(avpSessionID, u16(l.sid)), avp(avpCallSerial, u32(1))) }()
	c, err = l.expect(ctx, l2tpICRP)
	if err != nil {
		return fail(err)
	}
	if err := <-errs; err != nil {
		return fail(err)
	}
	s, ok := c.avps[avpSessionID]
	if !ok || len(s) != 2 {
		return fail(errors.New("the L2TP server sent no session ID"))
	}
	l.peerSid = binary.BigEndian.Uint16(s)
	// PPP exists before ICCN: the server's first LCP request may come right behind its acknowledgement
	l.ppp = newPPP(user, pass, auth, func(f []byte) error {
		h := make([]byte, 6, 6+len(f))
		binary.BigEndian.PutUint16(h, 0x0002)
		binary.BigEndian.PutUint16(h[2:], l.peerTid)
		binary.BigEndian.PutUint16(h[4:], l.peerSid)
		return l.write(append(h, f...))
	})
	if err := l.send(ctx, l2tpICCN, avp(avpTxSpeed, u32(100000000)), avp(avpFramingType, u32(1))); err != nil {
		return fail(err)
	}
	res, err := l.ppp.negotiate(ctx)
	if err != nil {
		return fail(err)
	}
	return l, res, nil
}

func (l *l2tpLink) Close() error {
	if l.ppp != nil {
		l.ppp.close()
	}
	ctx, cancel := context.WithTimeout(context.Background(), 2*time.Second)
	defer cancel()
	l.send(ctx, l2tpStop, avp(avpTunnelID, u16(l.tid)), avp(avpResult, u16(1))) // best effort
	l.end(errors.New("closed"))
	return l.conn.Close()
}
