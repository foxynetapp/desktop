package main

// MS-CHAPv2 (RFC 2759) and its MPPE master keys (RFC 3079). The keys feed SSTP's crypto binding.

import (
	"crypto/des"
	"crypto/sha1"
	"encoding/hex"
	"strings"
	"unicode/utf16"

	"golang.org/x/crypto/md4"
)

func ntPasswordHash(pass string) []byte {
	h := md4.New()
	for _, u := range utf16.Encode([]rune(pass)) {
		h.Write([]byte{byte(u), byte(u >> 8)})
	}
	return h.Sum(nil)
}

func md4sum(b []byte) []byte { h := md4.New(); h.Write(b); return h.Sum(nil) }

func challengeHash(peer, auth []byte, user string) []byte {
	if i := strings.LastIndexByte(user, '\\'); i >= 0 {
		user = user[i+1:] // a DOMAIN\user name hashes without the domain
	}
	h := sha1.New()
	h.Write(peer)
	h.Write(auth)
	h.Write([]byte(user))
	return h.Sum(nil)[:8]
}

// desKey spreads 7 key bytes over 8 (the low bit of each is parity, ignored by crypto/des).
func desKey(k []byte) []byte {
	return []byte{
		k[0], k[0]<<7 | k[1]>>1, k[1]<<6 | k[2]>>2, k[2]<<5 | k[3]>>3,
		k[3]<<4 | k[4]>>4, k[4]<<3 | k[5]>>5, k[5]<<2 | k[6]>>6, k[6] << 1,
	}
}

func challengeResponse(chal, pwHash []byte) []byte {
	z := make([]byte, 21)
	copy(z, pwHash)
	out := make([]byte, 24)
	for i := 0; i < 3; i++ {
		c, _ := des.NewCipher(desKey(z[i*7 : i*7+7]))
		c.Encrypt(out[i*8:], chal)
	}
	return out
}

func ntResponse(auth, peer []byte, user, pass string) []byte {
	return challengeResponse(challengeHash(peer, auth, user), ntPasswordHash(pass))
}

var (
	magic1 = []byte("Magic server to client signing constant")
	magic2 = []byte("Pad to make it do more than one iteration")
)

// authenticatorResponse is the "S=…" the server must send back: it proves the server knows the password too.
func authenticatorResponse(pass string, nt, peer, auth []byte, user string) string {
	h := sha1.New()
	h.Write(md4sum(ntPasswordHash(pass)))
	h.Write(nt)
	h.Write(magic1)
	d := h.Sum(nil)
	h = sha1.New()
	h.Write(d)
	h.Write(challengeHash(peer, auth, user))
	h.Write(magic2)
	return "S=" + strings.ToUpper(hex.EncodeToString(h.Sum(nil)))
}

// mppeKeys returns the client's 16-byte MPPE master send and receive keys (RFC 3079 3.4).
func mppeKeys(pass string, nt []byte) (send, recv []byte) {
	h := sha1.New()
	h.Write(md4sum(ntPasswordHash(pass)))
	h.Write(nt)
	h.Write([]byte("This is the MPPE Master Key"))
	master := h.Sum(nil)[:16]
	asym := func(magic string) []byte {
		h := sha1.New()
		h.Write(master)
		h.Write(make([]byte, 40))
		h.Write([]byte(magic))
		h.Write([]byte(strings.Repeat("\xf2", 40)))
		return h.Sum(nil)[:16]
	}
	const m2 = "On the client side, this is the send key; on the server side, it is the receive key."
	const m3 = "On the client side, this is the receive key; on the server side, it is the send key."
	return asym(m2), asym(m3)
}
