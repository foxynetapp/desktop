package main

// SSTP client (MS-SSTP): PPP over an HTTPS duplex POST. The server's certificate is verified against the system
// roots and the host name (no "skip" path: MS-CHAPv2 is only acceptable inside a verified TLS channel), and the
// crypto binding ties the PPP authentication to that TLS session.

import (
	"bufio"
	"context"
	"crypto/hmac"
	"crypto/rand"
	"crypto/sha1"
	"crypto/sha256"
	"crypto/tls"
	"crypto/x509"
	"encoding/binary"
	"errors"
	"fmt"
	"hash"
	"io"
	"net"
	"strings"
	"sync"
	"time"
)

const (
	sstpConnectRequest = 0x0001
	sstpConnectAck     = 0x0002
	sstpConnectNak     = 0x0003
	sstpConnected      = 0x0004
	sstpAbort          = 0x0005
	sstpDisconnect     = 0x0006
	sstpDisconnectAck  = 0x0007
	sstpEchoRequest    = 0x0008
	sstpEchoResponse   = 0x0009
)

// sstpSuites is Go's secure TLS 1.2 list, then RSA key exchange (AES-GCM only) as a fallback: SSTP servers
// (Windows RRAS, SoftEther) often offer nothing else, and Go dropped those suites from its defaults. ECDHE still
// wins whenever the server has it; TLS 1.3 isn't affected (its suites aren't configurable).
func sstpSuites() []uint16 {
	var ids []uint16
	for _, c := range tls.CipherSuites() {
		ids = append(ids, c.ID)
	}
	return append(ids, tls.TLS_RSA_WITH_AES_256_GCM_SHA384, tls.TLS_RSA_WITH_AES_128_GCM_SHA256)
}

// sstpRoots overrides the system roots (tests only).
var sstpRoots *x509.CertPool

type sstpLink struct {
	conn  net.Conn
	r     *bufio.Reader
	wmu   sync.Mutex
	ppp   *ppp
	nonce []byte
	hashP byte // 1 SHA-1, 2 SHA-256 (the server's offer, SHA-256 preferred)
}

func (s *sstpLink) write(control bool, body []byte) error {
	if len(body)+4 > 0x0FFF {
		return errors.New("SSTP packet too large")
	}
	b := make([]byte, 4+len(body))
	b[0] = 0x10
	if control {
		b[1] = 1
	}
	binary.BigEndian.PutUint16(b[2:], uint16(len(b)))
	copy(b[4:], body)
	s.wmu.Lock()
	defer s.wmu.Unlock()
	_, err := s.conn.Write(b)
	return err
}

func sstpControl(msg uint16, attrs ...[]byte) []byte {
	b := make([]byte, 4)
	binary.BigEndian.PutUint16(b, msg)
	binary.BigEndian.PutUint16(b[2:], uint16(len(attrs)))
	for _, a := range attrs {
		b = append(b, a...)
	}
	return b
}

func sstpAttr(id byte, value []byte) []byte {
	a := []byte{0, id, 0, 0}
	binary.BigEndian.PutUint16(a[2:], uint16(4+len(value)))
	return append(a, value...)
}

func (s *sstpLink) read() (control bool, body []byte, err error) {
	var h [4]byte
	if _, err = io.ReadFull(s.r, h[:]); err != nil {
		return
	}
	n := int(binary.BigEndian.Uint16(h[2:]) & 0x0FFF)
	if h[0] != 0x10 || n < 4 {
		return false, nil, errors.New("not an SSTP server")
	}
	body = make([]byte, n-4)
	_, err = io.ReadFull(s.r, body)
	return h[1]&1 == 1, body, err
}

// dialSSTP connects, authenticates and negotiates IP. dial opens the protected TCP connection to addr.
func dialSSTP(ctx context.Context, dial func(ctx context.Context) (net.Conn, error), host string, user, pass string, auth pppAuth) (*sstpLink, pppResult, error) {
	raw, err := dial(ctx)
	if err != nil {
		return nil, pppResult{}, err
	}
	conn := tls.Client(raw, &tls.Config{ServerName: host, MinVersion: tls.VersionTLS12, RootCAs: sstpRoots, CipherSuites: sstpSuites()})
	ok := false
	defer func() {
		if !ok {
			conn.Close()
		}
	}()
	if d, has := ctx.Deadline(); has {
		conn.SetDeadline(d)
	}
	if err := conn.HandshakeContext(ctx); err != nil {
		// the hosts report this prefix as a refused certificate, not an unreachable server
		var cert *tls.CertificateVerificationError
		if errors.As(err, &cert) {
			return nil, pppResult{}, fmt.Errorf("server certificate: %w", err)
		}
		return nil, pppResult{}, fmt.Errorf("TLS with the SSTP server: %w", err)
	}
	s := &sstpLink{conn: conn, r: bufio.NewReader(conn)}
	corr := make([]byte, 16)
	rand.Read(corr)
	req := "SSTP_DUPLEX_POST /sra_{BA195980-CD49-458b-9E23-C84EE0ADCD75}/ HTTP/1.1\r\n" +
		"Host: " + host + "\r\nContent-Length: 18446744073709551615\r\n" +
		fmt.Sprintf("SSTPCORRELATIONID: {%X-%X-%X-%X-%X}\r\n\r\n", corr[0:4], corr[4:6], corr[6:8], corr[8:10], corr[10:16])
	if _, err := io.WriteString(conn, req); err != nil {
		return nil, pppResult{}, err
	}
	status, err := s.r.ReadString('\n')
	if err != nil {
		return nil, pppResult{}, err
	}
	if f := strings.Fields(status); len(f) < 2 || f[1] != "200" {
		return nil, pppResult{}, fmt.Errorf("the server refused SSTP: %s", strings.TrimSpace(status))
	}
	for {
		l, err := s.r.ReadString('\n')
		if err != nil {
			return nil, pppResult{}, err
		}
		if strings.TrimSpace(l) == "" {
			break
		}
	}
	if err := s.write(true, sstpControl(sstpConnectRequest, sstpAttr(1, []byte{0, 1}))); err != nil {
		return nil, pppResult{}, err
	}
	for s.nonce == nil {
		ctl, body, err := s.read()
		if err != nil {
			return nil, pppResult{}, err
		}
		if !ctl || len(body) < 4 {
			continue
		}
		switch binary.BigEndian.Uint16(body) {
		case sstpConnectAck:
			// Crypto Binding Request: reserved(3) hash-bitmask(1) nonce(32)
			a := body[4:]
			if len(a) < 40 || a[1] != 4 {
				return nil, pppResult{}, errors.New("the SSTP server sent no crypto binding request")
			}
			if a[7]&2 != 0 {
				s.hashP = 2
			} else if a[7]&1 != 0 {
				s.hashP = 1
			} else {
				return nil, pppResult{}, errors.New("the SSTP server offers no known hash")
			}
			s.nonce = append([]byte{}, a[8:40]...)
		case sstpConnectNak:
			return nil, pppResult{}, errors.New("the server refused the SSTP call")
		case sstpAbort, sstpDisconnect:
			return nil, pppResult{}, errors.New("the server closed the SSTP call")
		}
	}
	s.ppp = newPPP(user, pass, auth, func(f []byte) error { return s.write(false, f) })
	go s.readLoop()
	res, err := s.ppp.negotiate(ctx)
	if err != nil {
		s.ppp.fail(err)
		return nil, pppResult{}, err
	}
	if err := s.write(true, s.callConnected(res.HLAK)); err != nil {
		return nil, pppResult{}, err
	}
	conn.SetDeadline(time.Time{})
	ok = true
	return s, res, nil
}

// callConnected builds Call Connected with the crypto binding (MS-SSTP 3.2.5.2): the server certificate's hash
// and a compound MAC over the whole message keyed by CMK = PRF(HLAK, "SSTP inner method derived CMK").
func (s *sstpLink) callConnected(hlak []byte) []byte {
	newHash := sha256.New
	size := 32
	if s.hashP == 1 {
		newHash, size = func() hash.Hash { return sha1.New() }, 20
	}
	leaf := s.conn.(*tls.Conn).ConnectionState().PeerCertificates[0].Raw
	ch := newHash()
	ch.Write(leaf)
	certHash := make([]byte, 32)
	copy(certHash, ch.Sum(nil))
	v := make([]byte, 0, 100)
	v = append(v, 0, 0, 0, s.hashP)
	v = append(v, s.nonce...)
	v = append(v, certHash...)
	v = append(v, make([]byte, 32)...) // compound MAC, filled below
	body := sstpControl(sstpConnected, sstpAttr(3, v))
	msg := make([]byte, 4+len(body))
	msg[0], msg[1] = 0x10, 1
	binary.BigEndian.PutUint16(msg[2:], uint16(len(msg)))
	copy(msg[4:], body)
	seed := append([]byte("SSTP inner method derived CMK"), byte(size), byte(size>>8), 1)
	km := hmac.New(newHash, hlak)
	km.Write(seed)
	cmk := km.Sum(nil)
	mm := hmac.New(newHash, cmk)
	mm.Write(msg)
	copy(body[len(body)-32:], mm.Sum(nil))
	return body
}

func (s *sstpLink) readLoop() {
	for {
		ctl, body, err := s.read()
		if err != nil {
			s.ppp.fail(fmt.Errorf("the SSTP connection ended: %w", err))
			return
		}
		if !ctl {
			s.ppp.input(body)
			continue
		}
		if len(body) < 4 {
			continue
		}
		switch binary.BigEndian.Uint16(body) {
		case sstpEchoRequest:
			s.write(true, sstpControl(sstpEchoResponse))
		case sstpDisconnect:
			s.write(true, sstpControl(sstpDisconnectAck))
			s.ppp.fail(errors.New("the server disconnected"))
			return
		case sstpAbort:
			s.ppp.fail(errors.New("the server aborted the SSTP call"))
			return
		}
	}
}

func (s *sstpLink) Close() error {
	s.ppp.close()
	s.write(true, sstpControl(sstpDisconnect))
	return s.conn.Close()
}
