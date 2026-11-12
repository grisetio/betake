package media

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
)

const (
	CodecH264 = "h264"
	CodecPNG  = "png"
	CodecJPEG = "jpeg"

	nalIDR = 5
	nalSPS = 7
	nalPPS = 8
)

type Rect struct {
	X      int `json:"x"`
	Y      int `json:"y"`
	Width  int `json:"width"`
	Height int `json:"height"`
}

func (r Rect) valid() bool {
	return r.X >= 0 && r.Y >= 0 && r.Width > 0 && r.Height > 0
}

type Unit struct {
	Type        string  `json:"type"`
	Stream      int64   `json:"stream"`
	Codec       string  `json:"codec"`
	Composite   int64   `json:"composite"`
	TimestampUS int64   `json:"timestamp_us"`
	Key         bool    `json:"key"`
	Width       int     `json:"width"`
	Height      int     `json:"height"`
	Profile     string  `json:"profile"`
	Source      Rect    `json:"source"`
	PixelRatio  float64 `json:"device_pixel_ratio"`
}

type Still struct {
	Type       string  `json:"type"`
	Stream     int64   `json:"stream"`
	Codec      string  `json:"codec"`
	Composite  int64   `json:"composite"`
	PixelRatio float64 `json:"device_pixel_ratio"`
	Rect
}

type JPEG struct {
	Type   string `json:"type"`
	Codec  string `json:"codec"`
	Width  int    `json:"width"`
	Height int    `json:"height"`
}

var (
	ErrNotAnnexB  = errors.New("the unit is not Annex-B")
	ErrKeyNotIDR  = errors.New("a key unit lacks an IDR slice with SPS and PPS before it")
	ErrIDRNotKey  = errors.New("a unit with an IDR slice is not marked key")
	pngSignature  = []byte("\x89PNG\r\n\x1a\n")
	jpegSignature = []byte{0xff, 0xd8, 0xff}
)

func ParseUnit(header json.RawMessage, payload []byte) (Unit, error) {
	var unit Unit
	if err := strict(header, &unit); err != nil {
		return Unit{}, err
	}
	if unit.Type != "frame" || unit.Codec != CodecH264 {
		return Unit{}, fmt.Errorf("not an H.264 unit: type %q codec %q", unit.Type, unit.Codec)
	}
	if unit.Composite < 1 || unit.TimestampUS < 0 || unit.Width <= 0 || unit.Height <= 0 ||
		unit.Width%2 != 0 || unit.Height%2 != 0 || len(unit.Profile) != 6 || !unit.Source.valid() ||
		!validRatio(unit.PixelRatio) {
		return Unit{}, errors.New("the H.264 unit header is out of range")
	}
	types, err := NALTypes(payload)
	if err != nil {
		return Unit{}, err
	}
	if unit.Key {
		if err := keyOrder(types); err != nil {
			return Unit{}, err
		}
	} else if bytes.IndexByte(types, nalIDR) >= 0 {
		return Unit{}, ErrIDRNotKey
	}
	return unit, nil
}

func validRatio(ratio float64) bool {
	return ratio > 0 && ratio <= 16
}

func keyOrder(types []byte) error {
	idr := bytes.IndexByte(types, nalIDR)
	sps := bytes.IndexByte(types, nalSPS)
	pps := bytes.IndexByte(types, nalPPS)
	if idr < 0 || sps < 0 || pps < 0 || sps > idr || pps > idr {
		return ErrKeyNotIDR
	}
	return nil
}

func ParseStill(header json.RawMessage, payload []byte) (Still, error) {
	var still Still
	if err := strict(header, &still); err != nil {
		return Still{}, err
	}
	if still.Type != "still" || still.Codec != CodecPNG || still.Composite < 1 || !still.Rect.valid() ||
		!validRatio(still.PixelRatio) {
		return Still{}, errors.New("the still header is out of range")
	}
	if !bytes.HasPrefix(payload, pngSignature) {
		return Still{}, errors.New("the still is not a PNG")
	}
	return still, nil
}

func ParseJPEG(header json.RawMessage, payload []byte) (JPEG, error) {
	var frame JPEG
	if err := strict(header, &frame); err != nil {
		return JPEG{}, err
	}
	if frame.Type != "frame" || frame.Codec != CodecJPEG || frame.Width <= 0 || frame.Height <= 0 {
		return JPEG{}, errors.New("the JPEG frame header is out of range")
	}
	if !bytes.HasPrefix(payload, jpegSignature) {
		return JPEG{}, errors.New("the frame is not a JPEG")
	}
	return frame, nil
}

func Codec(header json.RawMessage) (string, string, error) {
	var kind struct {
		Type  string `json:"type"`
		Codec string `json:"codec"`
	}
	if err := json.Unmarshal(header, &kind); err != nil {
		return "", "", err
	}
	return kind.Type, kind.Codec, nil
}

func strict(header json.RawMessage, into any) error {
	decoder := json.NewDecoder(bytes.NewReader(header))
	decoder.DisallowUnknownFields()
	return decoder.Decode(into)
}

func NALs(stream []byte) ([][]byte, error) {
	if !bytes.HasPrefix(stream, []byte{0, 0, 1}) && !bytes.HasPrefix(stream, []byte{0, 0, 0, 1}) {
		return nil, ErrNotAnnexB
	}
	var units [][]byte
	start := -1
	for i := 0; i+2 < len(stream); {
		if stream[i] == 0 && stream[i+1] == 0 && stream[i+2] == 1 {
			if start >= 0 {
				units = append(units, bytes.TrimRight(stream[start:i], "\x00"))
			}
			i += 3
			start = i
			continue
		}
		i++
	}
	if start >= 0 && start < len(stream) {
		units = append(units, stream[start:])
	}
	for _, unit := range units {
		if len(unit) == 0 {
			return nil, ErrNotAnnexB
		}
	}
	return units, nil
}

func NALTypes(stream []byte) ([]byte, error) {
	units, err := NALs(stream)
	if err != nil {
		return nil, err
	}
	types := make([]byte, len(units))
	for i, unit := range units {
		types[i] = unit[0] & 0x1f
	}
	return types, nil
}
