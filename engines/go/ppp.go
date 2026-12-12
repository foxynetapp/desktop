package main

// A PPP client (RFC 1661) for SSTP and L2TP: LCP, one authentication method (PAP RFC 1334, CHAP-MD5 RFC 1994 or
// MS-CHAPv2 RFC 2759, the one the profile names: a server can't downgrade it), IPCP with DNS (RFC 1332, 1877).
// Frames are synchronous (no HDLC flags or escaping); compression is refused, other network protocols
// (IPv6CP, CCP…) get a Protocol-Reject. Negotiation retransmits every 3 s; once up nothing runs on a timer
// except the transport's idle keepalive.

import (
	"bytes"
	"context"
	"crypto/md5"
	"crypto/rand"
	"encoding/binary"
	"errors"
	"fmt"
	"net/netip"
	"strings"
	"sync"
	"time"
)

const (
	protoIP   = 0x0021
	protoIPCP = 0x8021
	protoLCP  = 0xC021
	protoPAP  = 0xC023
	protoCHAP = 0xC223

	cConfReq = 1
	cConfAck = 2
	cConfNak = 3
	cConfRej = 4
	cTermReq = 5
	cTermAck = 6
	cCodeRej = 7
	cProtRej = 8
	cEchoReq = 9
	cEchoRep = 10

	chapMD5      = 5
	chapMSCHAPv2 = 0x81
)

// pppAuth is the profile's ppp_auth: "mschapv2", "chap" or "pap".
type pppAuth string

func (a pppAuth) option() []byte {
	switch a {
	case "pap":
		return []byte{0xC0, 0x23}
	case "chap":
		return []byte{0xC2, 0x23, chapMD5}
	default:
		return []byte{0xC2, 0x23, chapMSCHAPv2}
	}
}

// pppResult is what the link negotiated.
type pppResult struct {
	Addr netip.Addr
	DNS  []netip.Addr
	MTU  int
	// HLAK for SSTP's crypto binding: the client's MPPE receive key then send key (MS-CHAPv2), else zeros.
	HLAK []byte
}

type ppp struct {
	send func(frame []byte) error // one PPP frame: FF 03, protocol, information
	user string
	pass string
	auth pppAuth

	in   chan []byte  // control frames from the transport
	ip   func([]byte) // IP packets once up (set before up)
	id   byte
	res  pppResult
	mu   sync.Mutex
	up   bool
	done chan struct{}
	err  error
	once sync.Once

	// LCP / IPCP option state
	mru          uint16 // ours
	magic        []byte
	peerMRU      uint16
	ipcpOpts     map[byte][]byte
	authDone     bool
	authMS       struct{ auth, peer, nt []byte }
	lastActivity time.Time
}

func newPPP(user, pass string, auth pppAuth, send func([]byte) error) *ppp {
	if auth == "" {
		auth = "mschapv2"
	}
	p := &ppp{send: send, user: user, pass: pass, auth: auth, in: make(chan []byte, 16), done: make(chan struct{}), mru: 1400, peerMRU: 1500}
	p.magic = make([]byte, 4)
	rand.Read(p.magic)
	p.ipcpOpts = map[byte][]byte{3: {0, 0, 0, 0}, 129: {0, 0, 0, 0}, 131: {0, 0, 0, 0}}
	return p
}

// input takes one frame from the transport; IP goes straight to the tun once up, the rest to negotiation.
func (p *ppp) input(f []byte) {
	if len(f) >= 2 && f[0] == 0xFF && f[1] == 0x03 {
		f = f[2:]
	}
	if len(f) < 2 {
		return
	}
	var proto uint16
	if f[0]&1 == 1 { // compressed protocol field (we refuse PFC, but tolerate it)
		proto, f = uint16(f[0]), f[1:]
	} else {
		proto, f = binary.BigEndian.Uint16(f), f[2:]
	}
	p.mu.Lock()
	up, ip := p.up, p.ip
	p.lastActivity = time.Now()
	p.mu.Unlock()
	if proto == protoIP {
		if up && ip != nil {
			ip(f)
		}
		return
	}
	msg := make([]byte, 2+len(f))
	binary.BigEndian.PutUint16(msg, proto)
	copy(msg[2:], f)
	select {
	case p.in <- msg:
	case <-p.done:
	}
}

func (p *ppp) frame(proto uint16, info []byte) error {
	b := make([]byte, 4+len(info))
	b[0], b[1] = 0xFF, 0x03
	binary.BigEndian.PutUint16(b[2:], proto)
	copy(b[4:], info)
	return p.send(b)
}

// sendIP wraps one IP packet from the tun.
func (p *ppp) sendIP(pkt []byte) error { return p.frame(protoIP, pkt) }

func (p *ppp) packet(proto uint16, code, id byte, data []byte) error {
	b := make([]byte, 4+len(data))
	b[0], b[1] = code, id
	binary.BigEndian.PutUint16(b[2:], uint16(len(b)))
	copy(b[4:], data)
	return p.frame(proto, b)
}

func (p *ppp) fail(err error) {
	p.once.Do(func() { p.err = err; close(p.done) })
}

// Done is closed when the link ends; Err says why.
func (p *ppp) Done() <-chan struct{} { return p.done }
func (p *ppp) Err() error            { <-p.done; return p.err }

func opts(b []byte) (out [][]byte, ok bool) {
	for len(b) > 0 {
		if len(b) < 2 || int(b[1]) < 2 || int(b[1]) > len(b) {
			return nil, false
		}
		out = append(out, b[:b[1]])
		b = b[b[1]:]
	}
	return out, true
}

func (p *ppp) lcpRequest() []byte {
	var o []byte
	if p.mru != 0 {
		o = append(o, 1, 4, byte(p.mru>>8), byte(p.mru))
	}
	return append(o, append([]byte{5, 6}, p.magic...)...)
}

func (p *ppp) ipcpRequest() []byte {
	var o []byte
	for _, t := range []byte{3, 129, 131} {
		if v, ok := p.ipcpOpts[t]; ok {
			o = append(o, t, 6)
			o = append(o, v...)
		}
	}
	return o
}

// negotiate runs LCP, authentication and IPCP; it returns once IP can flow (then serve keeps answering).
func (p *ppp) negotiate(ctx context.Context) (pppResult, error) {
	ctx, cancel := context.WithTimeout(ctx, 30*time.Second)
	defer cancel()
	const (
		phLCP = iota
		phAuth
		phIPCP
	)
	phase := phLCP
	var ourAcked, peerAcked bool
	var reqID byte
	resend := func() error {
		switch phase {
		case phLCP:
			if !ourAcked {
				p.id++
				reqID = p.id
				return p.packet(protoLCP, cConfReq, reqID, p.lcpRequest())
			}
		case phAuth:
			if p.auth == "pap" && !p.authDone {
				p.id++
				reqID = p.id
				d := append([]byte{byte(len(p.user))}, p.user...)
				d = append(d, byte(len(p.pass)))
				return p.packet(protoPAP, 1, reqID, append(d, p.pass...))
			}
		case phIPCP:
			if !ourAcked {
				p.id++
				reqID = p.id
				return p.packet(protoIPCP, cConfReq, reqID, p.ipcpRequest())
			}
		}
		return nil
	}
	advance := func(next int) error {
		phase, ourAcked, peerAcked = next, false, false
		return resend()
	}
	if err := resend(); err != nil {
		return pppResult{}, err
	}
	tick := time.NewTicker(3 * time.Second)
	defer tick.Stop()
	authAsked := false
	for {
		select {
		case <-ctx.Done():
			return pppResult{}, fmt.Errorf("PPP negotiation timed out (%s)", [...]string{"LCP", "authentication", "IPCP"}[phase])
		case <-p.done:
			return pppResult{}, p.err
		case <-tick.C:
			if err := resend(); err != nil {
				return pppResult{}, err
			}
		case m := <-p.in:
			proto := binary.BigEndian.Uint16(m)
			b := m[2:]
			if len(b) < 4 {
				continue
			}
			code, id := b[0], b[1]
			n := int(binary.BigEndian.Uint16(b[2:]))
			if n < 4 || n > len(b) {
				continue
			}
			data := b[4:n]
			switch proto {
			case protoLCP:
				switch code {
				case cConfReq:
					authAsked = false
					ack, nak, rej := p.peerLCP(data, &authAsked)
					switch {
					case len(rej) > 0:
						p.packet(protoLCP, cConfRej, id, rej)
					case len(nak) > 0:
						p.packet(protoLCP, cConfNak, id, nak)
					default:
						p.packet(protoLCP, cConfAck, id, ack)
						peerAcked = true
					}
				case cConfAck:
					if phase == phLCP && id == reqID {
						ourAcked = true
					}
				case cConfNak, cConfRej:
					if phase == phLCP && id == reqID {
						p.lcpAdjust(code, data)
						resend()
					}
				case cTermReq:
					p.packet(protoLCP, cTermAck, id, nil)
					return pppResult{}, errors.New("the server ended the PPP link")
				case cEchoReq:
					if len(data) >= 4 {
						p.packet(protoLCP, cEchoRep, id, append(append([]byte{}, p.magic...), data[4:]...))
					}
				case cCodeRej, cProtRej:
					if len(data) >= 2 && code == cProtRej && binary.BigEndian.Uint16(data) == protoIPCP {
						return pppResult{}, errors.New("the server refused IPv4 (IPCP)")
					}
				}
				if phase == phLCP && ourAcked && peerAcked {
					if p.peerMRU < 576 {
						p.peerMRU = 576
					}
					if !authAsked {
						p.authDone = true // the server doesn't authenticate us
					}
					next := phAuth
					if p.authDone {
						next = phIPCP
					}
					if err := advance(next); err != nil {
						return pppResult{}, err
					}
				}
			case protoPAP:
				if phase != phAuth || id != reqID {
					continue
				}
				if code == 2 {
					p.authDone = true
					if err := advance(phIPCP); err != nil {
						return pppResult{}, err
					}
				} else if code == 3 {
					return pppResult{}, errors.New("the server refused the username or password (PAP)")
				}
			case protoCHAP:
				if phase != phAuth {
					continue
				}
				switch code {
				case 1: // Challenge
					if len(data) < 1 || int(data[0])+1 > len(data) {
						continue
					}
					chal := data[1 : 1+int(data[0])]
					if err := p.chapRespond(id, chal); err != nil {
						return pppResult{}, err
					}
				case 3: // Success
					if p.auth == "mschapv2" {
						want := authenticatorResponse(p.pass, p.authMS.nt, p.authMS.peer, p.authMS.auth, p.user)
						if !strings.HasPrefix(strings.ToUpper(string(data)), want) {
							return pppResult{}, errors.New("the server's MS-CHAPv2 answer doesn't prove it knows the password")
						}
						s, r := mppeKeys(p.pass, p.authMS.nt)
						p.res.HLAK = append(r, s...)
					}
					p.authDone = true
					if err := advance(phIPCP); err != nil {
						return pppResult{}, err
					}
				case 4:
					return pppResult{}, fmt.Errorf("the server refused the username or password (%s)", strings.TrimSpace(string(data)))
				}
			case protoIPCP:
				if phase != phIPCP {
					if code == cConfReq { // early IPCP: nothing to agree yet
						continue
					}
					continue
				}
				switch code {
				case cConfReq:
					ack, rej := p.peerIPCP(data)
					if len(rej) > 0 {
						p.packet(protoIPCP, cConfRej, id, rej)
					} else {
						p.packet(protoIPCP, cConfAck, id, ack)
						peerAcked = true
					}
				case cConfAck:
					if id == reqID {
						ourAcked = true
					}
				case cConfNak, cConfRej:
					if id != reqID {
						continue
					}
					o, ok := opts(data)
					if !ok {
						continue
					}
					for _, x := range o {
						if code == cConfRej {
							if x[0] == 3 {
								return pppResult{}, errors.New("the server won't assign an IPv4 address")
							}
							delete(p.ipcpOpts, x[0])
						} else if _, mine := p.ipcpOpts[x[0]]; mine && len(x) == 6 {
							p.ipcpOpts[x[0]] = append([]byte{}, x[2:]...)
						}
					}
					resend()
				case cTermReq:
					p.packet(protoIPCP, cTermAck, id, nil)
					return pppResult{}, errors.New("the server closed IPCP")
				}
				if ourAcked && peerAcked {
					a, _ := netip.AddrFromSlice(p.ipcpOpts[3])
					if !a.IsValid() || a.IsUnspecified() {
						return pppResult{}, errors.New("the server assigned no IPv4 address")
					}
					p.res.Addr = a
					for _, t := range []byte{129, 131} {
						if v, ok := p.ipcpOpts[t]; ok {
							if d, _ := netip.AddrFromSlice(v); d.IsValid() && !d.IsUnspecified() {
								p.res.DNS = append(p.res.DNS, d)
							}
						}
					}
					mtu := int(p.peerMRU)
					if mtu > int(p.mru) {
						mtu = int(p.mru)
					}
					p.res.MTU = mtu
					if p.res.HLAK == nil {
						p.res.HLAK = make([]byte, 32)
					}
					return p.res, nil
				}
			default:
				// IPv6CP, CCP and anything else: not spoken
				p.packet(protoLCP, cProtRej, p.nextID(), m)
			}
		}
	}
}

func (p *ppp) nextID() byte { p.mu.Lock(); defer p.mu.Unlock(); p.id++; return p.id }

// peerLCP answers the server's LCP options: Ack (all), Nak (counter-proposals) or Reject (unknown).
func (p *ppp) peerLCP(data []byte, authAsked *bool) (ack, nak, rej []byte) {
	o, ok := opts(data)
	if !ok {
		return nil, nil, nil
	}
	for _, x := range o {
		switch x[0] {
		case 1: // MRU
			if len(x) == 4 {
				p.peerMRU = binary.BigEndian.Uint16(x[2:])
			}
		case 3: // authentication protocol
			*authAsked = true
			if !bytes.Equal(x[2:], p.auth.option()) {
				nak = append(nak, append([]byte{3, byte(2 + len(p.auth.option()))}, p.auth.option()...)...)
			}
		case 5: // magic number
		default: // ACCM, PFC, ACFC, multilink, callback…
			if x[0] != 2 { // ACCM is meaningless on a synchronous link: accept it
				rej = append(rej, x...)
			}
		}
	}
	return data, nak, rej
}

func (p *ppp) lcpAdjust(code byte, data []byte) {
	o, _ := opts(data)
	for _, x := range o {
		if x[0] == 1 {
			if code == cConfRej {
				p.mru = 0
			} else if len(x) == 4 {
				p.mru = binary.BigEndian.Uint16(x[2:])
			}
		}
		if x[0] == 5 {
			rand.Read(p.magic)
		}
	}
}

// peerIPCP accepts the server's own address; anything else (VJ compression…) is rejected.
func (p *ppp) peerIPCP(data []byte) (ack, rej []byte) {
	o, ok := opts(data)
	if !ok {
		return nil, nil
	}
	for _, x := range o {
		if x[0] != 3 {
			rej = append(rej, x...)
		}
	}
	return data, rej
}

func (p *ppp) chapRespond(id byte, chal []byte) error {
	var val []byte
	switch p.auth {
	case "chap":
		h := md5.New()
		h.Write([]byte{id})
		h.Write([]byte(p.pass))
		h.Write(chal)
		val = h.Sum(nil)
	case "mschapv2":
		if len(chal) != 16 {
			return errors.New("the server sent a malformed MS-CHAPv2 challenge")
		}
		peer := make([]byte, 16)
		rand.Read(peer)
		nt := ntResponse(chal, peer, p.user, p.pass)
		p.authMS.auth, p.authMS.peer, p.authMS.nt = append([]byte{}, chal...), peer, nt
		val = append(append(append(peer, make([]byte, 8)...), nt...), 0)
	default:
		return errors.New("the server asked for CHAP, but the profile uses PAP")
	}
	d := append([]byte{byte(len(val))}, val...)
	return p.packet(protoCHAP, 2, id, append(d, p.user...))
}

// start delivers IP packets to ip from now on and keeps the link answering (LCP echoes, termination) in the
// background; Done/Err report its end.
func (p *ppp) start(ip func([]byte)) {
	p.mu.Lock()
	p.ip, p.up = ip, true
	p.mu.Unlock()
	go p.serve()
}

func (p *ppp) serve() error {
	for {
		select {
		case <-p.done:
			return p.err
		case m := <-p.in:
			proto := binary.BigEndian.Uint16(m)
			b := m[2:]
			if len(b) < 4 {
				continue
			}
			code, id := b[0], b[1]
			switch {
			case proto == protoLCP && code == cEchoReq && len(b) >= 8:
				p.packet(protoLCP, cEchoRep, id, append(append([]byte{}, p.magic...), b[8:]...))
			case proto == protoLCP && code == cTermReq:
				p.packet(protoLCP, cTermAck, id, nil)
				p.fail(errors.New("the server ended the PPP link"))
			case (proto == protoLCP || proto == protoIPCP || proto == protoCHAP || proto == protoPAP):
				// late retransmits and echo replies: nothing to do
			default:
				p.packet(protoLCP, cProtRej, p.nextID(), m)
			}
		}
	}
}

// echo sends one LCP Echo-Request (the transport's idle keepalive).
func (p *ppp) echo() error {
	return p.packet(protoLCP, cEchoReq, p.nextID(), append([]byte{}, p.magic...))
}

// idle reports how long nothing arrived.
func (p *ppp) idle() time.Duration {
	p.mu.Lock()
	defer p.mu.Unlock()
	return time.Since(p.lastActivity)
}

// close says goodbye (best effort) and ends the link.
func (p *ppp) close() {
	p.packet(protoLCP, cTermReq, p.nextID(), nil)
	p.fail(errors.New("closed"))
}
