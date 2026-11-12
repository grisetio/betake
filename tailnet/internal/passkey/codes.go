package passkey

import (
	"crypto/rand"
	"crypto/sha256"
	"encoding/base64"
	"strings"

	"github.com/google/uuid"
)

const (
	codeAlphabet = "ABCDEFGHJKMNPQRSTUVWXYZ23456789"
	tokenBytes   = 32
	SetupCode    = 6
	AddCode      = 8
)

func newToken() string {
	raw := make([]byte, tokenBytes)
	rand.Read(raw)
	return base64.RawURLEncoding.EncodeToString(raw)
}

func digest(secret string) [sha256.Size]byte {
	return sha256.Sum256([]byte(secret))
}

func newCode(length int) string {
	var code strings.Builder
	raw := make([]byte, 1)
	for code.Len() < length {
		rand.Read(raw)
		if int(raw[0]) >= 256-256%len(codeAlphabet) {
			continue
		}
		code.WriteByte(codeAlphabet[int(raw[0])%len(codeAlphabet)])
	}
	return code.String()
}

func normalCode(entered string) string {
	return strings.ToUpper(strings.NewReplacer(" ", "", "-", "").Replace(strings.TrimSpace(entered)))
}

var providers = map[uuid.UUID]string{
	uuid.MustParse("d548826e-79b4-db40-a3d8-11116f7e8349"): "Bitwarden",
	uuid.MustParse("fbfc3007-154e-4ecc-8c0b-6e020557d7bd"): "iCloud Keychain",
	uuid.MustParse("ea9b8d66-4d01-1d21-3ce4-b6b48cb575d4"): "Google Password Manager",
	uuid.MustParse("adce0002-35bc-c60a-648b-0b25f1f05503"): "Chrome on Mac",
	uuid.MustParse("bada5566-a7aa-401f-bd96-45619a55120d"): "1Password",
	uuid.MustParse("08987058-cadc-4b81-b6e1-30de50dcbe96"): "Windows Hello",
}

func providerName(aaguid []byte) string {
	id, err := uuid.FromBytes(aaguid)
	if err != nil {
		return "passkey"
	}
	if name, ok := providers[id]; ok {
		return name
	}
	return "passkey"
}
