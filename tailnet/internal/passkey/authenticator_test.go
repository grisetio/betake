package passkey

import (
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/sha256"
	"encoding/base64"
	"encoding/binary"
	"encoding/json"
	"testing"

	"github.com/fxamacker/cbor/v2"
	"github.com/go-webauthn/webauthn/protocol"
)

const (
	flagUP = 0x01
	flagUV = 0x04
	flagAT = 0x40
)

var softwareAAGUID = []byte("live-web-test-01")

type authenticator struct {
	key    *ecdsa.PrivateKey
	id     []byte
	handle []byte
	count  uint32
}

func newAuthenticator(t *testing.T) *authenticator {
	t.Helper()
	key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	id := make([]byte, 16)
	rand.Read(id)
	return &authenticator{key: key, id: id}
}

type ceremony struct {
	kind   string
	origin string
	rpID   string
	flags  byte
	count  *uint32
}

func encode(raw []byte) string { return base64.RawURLEncoding.EncodeToString(raw) }

func clientData(t *testing.T, kind string, challenge protocol.URLEncodedBase64, origin string) []byte {
	t.Helper()
	data, err := json.Marshal(map[string]any{
		"type":        kind,
		"challenge":   encode(challenge),
		"origin":      origin,
		"crossOrigin": false,
	})
	if err != nil {
		t.Fatal(err)
	}
	return data
}

func authData(rpID string, flags byte, count uint32, attested []byte) []byte {
	hash := sha256.Sum256([]byte(rpID))
	data := append(hash[:], flags)
	data = binary.BigEndian.AppendUint32(data, count)
	return append(data, attested...)
}

func (a *authenticator) coseKey(t *testing.T) []byte {
	t.Helper()
	x := make([]byte, 32)
	y := make([]byte, 32)
	a.key.PublicKey.X.FillBytes(x)
	a.key.PublicKey.Y.FillBytes(y)
	key, err := cbor.Marshal(map[int]any{1: 2, 3: -7, -1: 1, -2: x, -3: y})
	if err != nil {
		t.Fatal(err)
	}
	return key
}

func (a *authenticator) create(t *testing.T, options protocol.CredentialCreation, c ceremony) []byte {
	t.Helper()
	handle, err := base64.RawURLEncoding.DecodeString(options.Response.User.ID.(string))
	if err != nil {
		t.Fatal(err)
	}
	a.handle = handle
	attested := append([]byte{}, softwareAAGUID...)
	attested = binary.BigEndian.AppendUint16(attested, uint16(len(a.id)))
	attested = append(attested, a.id...)
	attested = append(attested, a.coseKey(t)...)
	object, err := cbor.Marshal(map[string]any{
		"fmt":      "none",
		"attStmt":  map[string]any{},
		"authData": authData(c.rpID, c.flags|flagAT, 0, attested),
	})
	if err != nil {
		t.Fatal(err)
	}
	body, err := json.Marshal(map[string]any{
		"id":    encode(a.id),
		"rawId": encode(a.id),
		"type":  "public-key",
		"response": map[string]any{
			"clientDataJSON":    encode(clientData(t, "webauthn.create", options.Response.Challenge, c.origin)),
			"attestationObject": encode(object),
			"transports":        []string{"internal"},
		},
		"clientExtensionResults": map[string]any{},
	})
	if err != nil {
		t.Fatal(err)
	}
	return body
}

func (a *authenticator) get(t *testing.T, options protocol.CredentialAssertion, c ceremony) []byte {
	t.Helper()
	if c.count != nil {
		a.count = *c.count
	} else {
		a.count++
	}
	data := authData(c.rpID, c.flags, a.count, nil)
	client := clientData(t, "webauthn.get", options.Response.Challenge, c.origin)
	clientHash := sha256.Sum256(client)
	signed := sha256.Sum256(append(append([]byte{}, data...), clientHash[:]...))
	signature, err := ecdsa.SignASN1(rand.Reader, a.key, signed[:])
	if err != nil {
		t.Fatal(err)
	}
	body, err := json.Marshal(map[string]any{
		"id":    encode(a.id),
		"rawId": encode(a.id),
		"type":  "public-key",
		"response": map[string]any{
			"clientDataJSON":    encode(client),
			"authenticatorData": encode(data),
			"signature":         encode(signature),
			"userHandle":        encode(a.handle),
		},
		"clientExtensionResults": map[string]any{},
	})
	if err != nil {
		t.Fatal(err)
	}
	return body
}
