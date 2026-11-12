package media_test

import (
	"crypto/sha256"
	_ "embed"
	"encoding/hex"
	"encoding/json"
	"errors"
	"os"
	"testing"

	"live-web/tailnet/internal/media"
	"live-web/tailnet/internal/media/mediatest"
)

func TestFixtureMatchesItsProvenance(t *testing.T) {
	data, err := os.ReadFile("mediatest/units.h264")
	if err != nil {
		t.Fatal(err)
	}
	sum := sha256.Sum256(data)
	if got := hex.EncodeToString(sum[:]); got != "19d3a1ce459aa0cdc44f511b98af71d663886ded70f75ad97e30298fe7dfcdec" {
		t.Fatalf("units.h264 sha256 = %s", got)
	}
}

func TestFixtureUnitsParse(t *testing.T) {
	units := mediatest.Units(1)
	if len(units) != mediatest.FixtureUnits {
		t.Fatalf("units = %d", len(units))
	}
	for i, unit := range units {
		parsed, err := media.ParseUnit(unit.Header, unit.Payload)
		if err != nil {
			t.Fatalf("unit %d: %v", i, err)
		}
		if wantKey := i%mediatest.FixtureKeyGap == 0; parsed.Key != wantKey {
			t.Fatalf("unit %d key = %v", i, parsed.Key)
		}
		if parsed.Profile != mediatest.FixtureProfile {
			t.Fatalf("unit %d profile = %s", i, parsed.Profile)
		}
	}
}

func edit(t *testing.T, header json.RawMessage, change func(map[string]any)) json.RawMessage {
	t.Helper()
	var fields map[string]any
	if err := json.Unmarshal(header, &fields); err != nil {
		t.Fatal(err)
	}
	change(fields)
	out, _ := json.Marshal(fields)
	return out
}

func TestParseUnitRefusals(t *testing.T) {
	units := mediatest.Units(1)
	key, delta := units[0], units[1]
	cases := []struct {
		name    string
		header  json.RawMessage
		payload []byte
		want    error
	}{
		{"jpeg codec", edit(t, key.Header, func(f map[string]any) { f["codec"] = "jpeg" }), key.Payload, nil},
		{"unknown field", edit(t, key.Header, func(f map[string]any) { f["extra"] = 1 }), key.Payload, nil},
		{"odd width", edit(t, key.Header, func(f map[string]any) { f["width"] = 127 }), key.Payload, nil},
		{"no pixel ratio", edit(t, key.Header, func(f map[string]any) { delete(f, "device_pixel_ratio") }), key.Payload, nil},
		{"composite zero", edit(t, key.Header, func(f map[string]any) { f["composite"] = 0 }), key.Payload, nil},
		{"key without IDR", edit(t, delta.Header, func(f map[string]any) { f["key"] = true }), delta.Payload, media.ErrKeyNotIDR},
		{"IDR not key", edit(t, key.Header, func(f map[string]any) { f["key"] = false }), key.Payload, media.ErrIDRNotKey},
		{"not annex-b", key.Header, key.Payload[4:], media.ErrNotAnnexB},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			_, err := media.ParseUnit(c.header, c.payload)
			if err == nil || (c.want != nil && !errors.Is(err, c.want)) {
				t.Fatalf("ParseUnit = %v, want %v", err, c.want)
			}
		})
	}
}

func TestParseStill(t *testing.T) {
	header, payload := mediatest.Still(1, 4, media.Rect{X: 2, Y: 4, Width: 8, Height: 6}, 3)
	still, err := media.ParseStill(header, payload)
	if err != nil || still.Composite != 4 || still.Width != 8 {
		t.Fatalf("ParseStill = %+v, %v", still, err)
	}
	if _, err := media.ParseStill(header, []byte("not a png")); err == nil {
		t.Fatal("accepted a still that is not a PNG")
	}
}

func TestParseJPEG(t *testing.T) {
	header := json.RawMessage(`{"type":"frame","codec":"jpeg","width":4,"height":2}`)
	if _, err := media.ParseJPEG(header, []byte{0xff, 0xd8, 0xff, 0xe0}); err != nil {
		t.Fatal(err)
	}
	if _, err := media.ParseJPEG(header, []byte("png")); err == nil {
		t.Fatal("accepted a frame that is not a JPEG")
	}
}
