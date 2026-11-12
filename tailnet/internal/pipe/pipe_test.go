package pipe

import (
	"bytes"
	"encoding/hex"
	"encoding/json"
	"errors"
	"io"
	"os"
	"testing"
)

type golden struct {
	Header  json.RawMessage `json:"header"`
	Payload string          `json:"payload_hex,omitempty"`
	Binary  bool            `json:"binary"`
	Frame   string          `json:"frame_hex"`
}

func TestGoldenFramesDecode(t *testing.T) {
	data, err := os.ReadFile("testdata/frames.json")
	if err != nil {
		t.Fatal(err)
	}
	var frames []golden
	if err := json.Unmarshal(data, &frames); err != nil {
		t.Fatal(err)
	}
	for _, want := range frames {
		raw, _ := hex.DecodeString(want.Frame)
		got, err := New(&readWriter{Reader: bytes.NewReader(raw)}).Read()
		if err != nil {
			t.Fatalf("%s: %v", want.Frame, err)
		}
		payload, _ := hex.DecodeString(want.Payload)
		if got.Binary != want.Binary || !bytes.Equal(got.Payload, payload) || !sameJSON(t, got.Header, want.Header) {
			t.Fatalf("decoded %+v, want %+v", got, want)
		}
	}
}

func sameJSON(t *testing.T, a, b json.RawMessage) bool {
	var x, y any
	if json.Unmarshal(a, &x) != nil || json.Unmarshal(b, &y) != nil {
		t.Fatalf("not JSON: %s or %s", a, b)
	}
	ax, _ := json.Marshal(x)
	by, _ := json.Marshal(y)
	return bytes.Equal(ax, by)
}

type readWriter struct {
	io.Reader
	io.Writer
}

func TestRoundTrip(t *testing.T) {
	var buffer bytes.Buffer
	conn := New(&buffer)
	if err := conn.Send(map[string]any{"type": "ready", "host": "view.example.ts.net"}); err != nil {
		t.Fatal(err)
	}
	if err := conn.SendBinary(map[string]any{"type": "media", "handoff": "h1"}, []byte{0, 0, 0, 1, 0x65}); err != nil {
		t.Fatal(err)
	}
	first, err := conn.Read()
	if err != nil || first.Binary || first.Type() != "ready" {
		t.Fatalf("first = %+v, %v", first, err)
	}
	second, err := conn.Read()
	if err != nil || !second.Binary || second.Type() != "media" || !bytes.Equal(second.Payload, []byte{0, 0, 0, 1, 0x65}) {
		t.Fatalf("second = %+v, %v", second, err)
	}
}

func TestRefusals(t *testing.T) {
	cases := map[string][]byte{
		"too large":      {0xff, 0xff, 0xff, 0xff, 1},
		"unknown kind":   {0, 0, 0, 2, 9, '{', '}'},
		"not json":       {0, 0, 0, 1, 1, 'x'},
		"header overrun": {0, 0, 0, 6, 2, 0, 0, 0, 9, '{', '}'},
	}
	for name, raw := range cases {
		t.Run(name, func(t *testing.T) {
			_, err := New(&readWriter{Reader: bytes.NewReader(raw)}).Read()
			if err == nil {
				t.Fatal("accepted")
			}
			if name == "too large" && !errors.Is(err, ErrTooLarge) {
				t.Fatalf("err = %v", err)
			}
		})
	}
}
