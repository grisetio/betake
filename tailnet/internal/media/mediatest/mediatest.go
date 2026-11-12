package mediatest

import (
	"bytes"
	_ "embed"
	"encoding/json"
	"fmt"
	"image"
	"image/color"
	"image/png"

	"live-web/tailnet/internal/media"
)

//go:embed units.h264
var fixture []byte

const (
	FixtureWidth      = 128
	FixtureHeight     = 96
	FixtureProfile    = "42c01f"
	FixtureUnits      = 12
	FixtureKeyGap     = 6
	FixturePixelRatio = 2
	frameMicros       = 1_000_000 / 30
	audType           = 9
)

type Unit struct {
	Header  json.RawMessage
	Payload []byte
	Key     bool
}

func Units(stream int64) []Unit {
	nals, err := media.NALs(fixture)
	if err != nil {
		panic(err)
	}
	var groups [][][]byte
	for _, nal := range nals {
		if nal[0]&0x1f == audType || groups == nil {
			groups = append(groups, nil)
		}
		groups[len(groups)-1] = append(groups[len(groups)-1], nal)
	}
	units := make([]Unit, len(groups))
	for i, group := range groups {
		var payload bytes.Buffer
		key := false
		for _, nal := range group {
			payload.Write([]byte{0, 0, 0, 1})
			payload.Write(nal)
			key = key || nal[0]&0x1f == 5
		}
		header, _ := json.Marshal(media.Unit{
			Type: "frame", Stream: stream, Codec: media.CodecH264, Composite: int64(i + 1),
			TimestampUS: int64(i) * frameMicros, Key: key, Width: FixtureWidth, Height: FixtureHeight,
			Profile: FixtureProfile, Source: media.Rect{Width: FixtureWidth * 2, Height: FixtureHeight * 2},
			PixelRatio: FixturePixelRatio,
		})
		units[i] = Unit{Header: header, Payload: payload.Bytes(), Key: key}
	}
	return units
}

func Still(stream, composite int64, rect media.Rect, seed byte) (json.RawMessage, []byte) {
	picture := image.NewNRGBA(image.Rect(0, 0, rect.Width, rect.Height))
	for y := range rect.Height {
		for x := range rect.Width {
			picture.Set(x, y, color.NRGBA{R: byte(x) ^ seed, G: byte(y), B: seed, A: 255})
		}
	}
	var encoded bytes.Buffer
	if err := png.Encode(&encoded, picture); err != nil {
		panic(fmt.Sprint("encode still: ", err))
	}
	header, _ := json.Marshal(media.Still{
		Type: "still", Stream: stream, Codec: media.CodecPNG, Composite: composite, PixelRatio: FixturePixelRatio, Rect: rect,
	})
	return header, encoded.Bytes()
}
