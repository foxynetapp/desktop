package main

import (
	"bytes"
	"encoding/hex"
	"testing"
)

func unhex(s string) []byte { b, _ := hex.DecodeString(s); return b }

// RFC 2759 section 9.2 and RFC 3079 section 3.5.2 test vectors.
func TestMsChapV2Vectors(t *testing.T) {
	auth := unhex("5B5D7C7D7B3F2F3E3C2C602132262628")
	peer := unhex("21402324255E262A28295F2B3A337C7E")
	if got := challengeHash(peer, auth, "User"); !bytes.Equal(got, unhex("D02E4386BCE91226")) {
		t.Fatalf("challenge hash %x", got)
	}
	if got := ntPasswordHash("clientPass"); !bytes.Equal(got, unhex("44EBBA8D5312B8D611474411F56989AE")) {
		t.Fatalf("password hash %x", got)
	}
	nt := ntResponse(auth, peer, "User", "clientPass")
	if !bytes.Equal(nt, unhex("82309ECD8D708B5EA08FAA3981CD83544233114A3D85D6DF")) {
		t.Fatalf("nt response %x", nt)
	}
	if got := authenticatorResponse("clientPass", nt, peer, auth, "User"); got != "S=407A5589115FD0D6209F510FE9C04566932CDA56" {
		t.Fatalf("authenticator response %s", got)
	}
	send, recv := mppeKeys("clientPass", nt)
	// RFC 3079 3.5.3's SendStartKey128 is the server's send key (IsServer TRUE): the client's receive key
	if !bytes.Equal(recv, unhex("8B7CDC149B993A1BA118CB153F56DCCB")) {
		t.Fatalf("receive key %x", recv)
	}
	if len(send) != 16 || bytes.Equal(recv, send) {
		t.Fatalf("send key %x", send)
	}
}
