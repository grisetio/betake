package view

import (
	"encoding/json"

	"betake/tailnet/internal/reach"
	"betake/tailnet/internal/rtc"
)

const (
	TransportWebRTC    = "webrtc"
	TransportWebSocket = "websocket"

	FallbackNoCandidates = "no_candidates"
	FallbackICETimeout   = "ice_timeout"
	FallbackNoH264       = "no_h264"
)

var profiles = map[string]string{
	"constrained-baseline": rtc.ConstrainedBaseline,
	"constrained-high":     rtc.ConstrainedHigh,
}

type Caps struct {
	Min     int `json:"min"`
	Initial int `json:"initial"`
	Max     int `json:"max"`
}

func (c Caps) rtc() rtc.Caps { return rtc.Caps{Min: c.Min, Initial: c.Initial, Max: c.Max} }

type Open struct {
	Type       string   `json:"type"`
	Handoff    string   `json:"handoff"`
	Site       string   `json:"site"`
	Reason     string   `json:"reason"`
	NamedKeys  []string `json:"named_keys"`
	PathPoints int      `json:"path_points"`
	Profile    string   `json:"profile"`
	Caps       Caps     `json:"caps"`
}

type Close struct {
	Type    string `json:"type"`
	Handoff string `json:"handoff"`
	Outcome string `json:"outcome"`
}

type SetCaps struct {
	Type    string `json:"type"`
	Handoff string `json:"handoff"`
	Caps    Caps   `json:"caps"`
}

type Control struct {
	Type    string          `json:"type"`
	Handoff string          `json:"handoff"`
	Message json.RawMessage `json:"message"`
}

type Media struct {
	Type    string          `json:"type"`
	Handoff string          `json:"handoff"`
	Media   json.RawMessage `json:"media"`
}

type Ready struct {
	Type string `json:"type"`
	Host string `json:"host"`
}

type Opened struct {
	Type    string `json:"type"`
	Handoff string `json:"handoff"`
	Link    string `json:"link"`
}

type Refused struct {
	Type    string `json:"type"`
	Handoff string `json:"handoff,omitempty"`
	Detail  string `json:"detail"`
}

type Viewer struct {
	Type      string `json:"type"`
	Handoff   string `json:"handoff"`
	Transport string `json:"transport,omitempty"`
}

type Input struct {
	Type    string `json:"type"`
	Handoff string `json:"handoff"`
	Message string `json:"message"`
}

type Keyframe struct {
	Type    string `json:"type"`
	Handoff string `json:"handoff"`
}

type Bitrate struct {
	Type    string `json:"type"`
	Handoff string `json:"handoff"`
	Bitrate int    `json:"bitrate"`
}

type FrameRate struct {
	Type    string `json:"type"`
	Handoff string `json:"handoff"`
	MaxFPS  int    `json:"max_fps"`
}

type Fallback struct {
	Type    string `json:"type"`
	Handoff string `json:"handoff"`
	Reason  string `json:"reason"`
}

type viewerMessage struct {
	Type    string          `json:"type"`
	SDP     string          `json:"sdp,omitempty"`
	Reason  string          `json:"reason,omitempty"`
	Message json.RawMessage `json:"message,omitempty"`
}

type handoffMessage struct {
	Type       string   `json:"type"`
	Site       string   `json:"site"`
	Reason     string   `json:"reason"`
	NamedKeys  []string `json:"named_keys"`
	PathPoints int      `json:"path_points"`
	ConnectMS  int64    `json:"connect_ms"`
	RestartMS  int64    `json:"restart_ms"`
	StillBytes int      `json:"still_chunk_bytes"`
	Frames     bool     `json:"frames,omitempty"`
}

type framesMessage struct {
	Type string `json:"type"`
}

type answerMessage struct {
	Type        string `json:"type"`
	SDP         string `json:"sdp"`
	Fingerprint string `json:"fingerprint"`
}

type peerGoneMessage struct {
	Type        string `json:"type"`
	Fingerprint string `json:"fingerprint"`
}

type pongMessage struct {
	Type string `json:"type"`
}

type replacedMessage struct {
	Type string `json:"type"`
}

type endedMessage struct {
	Type    string `json:"type"`
	Outcome string `json:"outcome"`
}

type pathMessage struct {
	Type string `json:"type"`
	reach.Path
}

type controlMessage struct {
	Type    string          `json:"type"`
	Message json.RawMessage `json:"message"`
}

type frameSize struct {
	Width  int `json:"width"`
	Height int `json:"height"`
}

type stillMessage struct {
	Type       string    `json:"type"`
	Composite  int64     `json:"composite"`
	RTP        uint32    `json:"rtp"`
	X          int       `json:"x"`
	Y          int       `json:"y"`
	Width      int       `json:"width"`
	Height     int       `json:"height"`
	Bytes      int       `json:"bytes"`
	Source     mediaRect `json:"source"`
	Frame      frameSize `json:"frame"`
	PixelRatio float64   `json:"device_pixel_ratio"`
}

type geometryMessage struct {
	Type       string    `json:"type"`
	RTP        uint32    `json:"rtp"`
	Source     mediaRect `json:"source"`
	Frame      frameSize `json:"frame"`
	PixelRatio float64   `json:"device_pixel_ratio"`
}

type mediaRect struct {
	X      int `json:"x"`
	Y      int `json:"y"`
	Width  int `json:"width"`
	Height int `json:"height"`
}
