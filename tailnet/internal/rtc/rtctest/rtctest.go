package rtctest

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"net"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/pion/ice/v4"
	"github.com/pion/interceptor"
	"github.com/pion/logging"
	"github.com/pion/rtcp"
	"github.com/pion/rtp/codecs"
	"github.com/pion/webrtc/v4"
	"github.com/pion/webrtc/v4/pkg/media/samplebuilder"
)

type Options struct {
	Conn         net.PacketConn
	NoCandidates bool
	Video        bool
}

type Sample struct {
	Data         []byte
	RTPTimestamp uint32
}

type StillHeader struct {
	Type      string          `json:"type"`
	Composite int64           `json:"composite"`
	RTP       uint32          `json:"rtp"`
	X         int             `json:"x"`
	Y         int             `json:"y"`
	Width     int             `json:"width"`
	Height    int             `json:"height"`
	Bytes     int             `json:"bytes"`
	Source    json.RawMessage `json:"source"`
	Frame     json.RawMessage `json:"frame"`
}

type Still struct {
	Header StillHeader
	PNG    []byte
}

type Viewer struct {
	Peer       *webrtc.PeerConnection
	Input      *webrtc.DataChannel
	Control    *webrtc.DataChannel
	StillChan  *webrtc.DataChannel
	Samples    chan Sample
	Stills     chan Still
	ControlIn  chan string
	Candidates chan []string
	ssrc       atomic.Uint32
}

func New(t testing.TB, options Options) *Viewer {
	t.Helper()
	quiet := logging.NewDefaultLoggerFactory()
	quiet.DefaultLogLevel = logging.LogLevelDisabled
	var settings webrtc.SettingEngine
	settings.LoggerFactory = quiet
	settings.SetNetworkTypes([]webrtc.NetworkType{webrtc.NetworkTypeUDP4})
	settings.SetICEMulticastDNSMode(ice.MulticastDNSModeDisabled)
	settings.SetIncludeLoopbackCandidate(true)
	switch {
	case options.NoCandidates:
		settings.SetInterfaceFilter(func(string) bool { return false })
		settings.SetIncludeLoopbackCandidate(false)
	case options.Conn != nil:
		settings.SetICEUDPMux(ice.NewUDPMuxDefault(ice.UDPMuxParams{UDPConn: options.Conn, Logger: quiet.NewLogger("ice")}))
	}
	engine := &webrtc.MediaEngine{}
	if err := engine.RegisterDefaultCodecs(); err != nil {
		t.Fatal(err)
	}
	registry := &interceptor.Registry{}
	if err := webrtc.RegisterDefaultInterceptors(engine, registry); err != nil {
		t.Fatal(err)
	}
	api := webrtc.NewAPI(webrtc.WithSettingEngine(settings), webrtc.WithMediaEngine(engine), webrtc.WithInterceptorRegistry(registry))
	peer, err := api.NewPeerConnection(webrtc.Configuration{})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { peer.Close() })
	viewer := &Viewer{
		Peer:       peer,
		Samples:    make(chan Sample, 256),
		Stills:     make(chan Still, 16),
		ControlIn:  make(chan string, 64),
		Candidates: make(chan []string, 1),
	}
	if options.Video {
		if _, err := peer.AddTransceiverFromKind(webrtc.RTPCodecTypeVideo,
			webrtc.RTPTransceiverInit{Direction: webrtc.RTPTransceiverDirectionRecvonly}); err != nil {
			t.Fatal(err)
		}
		peer.OnTrack(viewer.receive)
	}
	for _, label := range []string{"input", "control", "still"} {
		channel, err := peer.CreateDataChannel(label, nil)
		if err != nil {
			t.Fatal(err)
		}
		switch label {
		case "input":
			viewer.Input = channel
		case "control":
			viewer.Control = channel
			channel.OnMessage(func(message webrtc.DataChannelMessage) { viewer.ControlIn <- string(message.Data) })
		case "still":
			viewer.StillChan = channel
			viewer.collectStills(channel)
		}
	}
	var gathering sync.Mutex
	var gathered []string
	peer.OnICECandidate(func(candidate *webrtc.ICECandidate) {
		gathering.Lock()
		defer gathering.Unlock()
		if candidate == nil {
			select {
			case <-viewer.Candidates:
			default:
			}
			viewer.Candidates <- gathered
			return
		}
		gathered = append(gathered, candidate.ToJSON().Candidate)
	})
	return viewer
}

func (v *Viewer) Offer(t testing.TB, restart bool) webrtc.SessionDescription {
	t.Helper()
	var options *webrtc.OfferOptions
	if restart {
		options = &webrtc.OfferOptions{ICERestart: true}
	}
	offer, err := v.Peer.CreateOffer(options)
	if err != nil {
		t.Fatal(err)
	}
	if err := v.Peer.SetLocalDescription(offer); err != nil {
		t.Fatal(err)
	}
	return offer
}

func (v *Viewer) receive(track *webrtc.TrackRemote, _ *webrtc.RTPReceiver) {
	v.ssrc.Store(uint32(track.SSRC()))
	builder := samplebuilder.New(512, &codecs.H264Packet{}, track.Codec().ClockRate)
	for {
		packet, _, err := track.ReadRTP()
		if err != nil {
			return
		}
		builder.Push(packet)
		for sample := builder.Pop(); sample != nil; sample = builder.Pop() {
			select {
			case v.Samples <- Sample{Data: sample.Data, RTPTimestamp: sample.PacketTimestamp}:
			default:
			}
		}
	}
}

func (v *Viewer) RequestKeyframe() error {
	ssrc := v.ssrc.Load()
	if ssrc == 0 {
		return errors.New("no video track yet")
	}
	return v.Peer.WriteRTCP([]rtcp.Packet{&rtcp.PictureLossIndication{MediaSSRC: ssrc}})
}

func (v *Viewer) collectStills(channel *webrtc.DataChannel) {
	var current *Still
	channel.OnMessage(func(message webrtc.DataChannelMessage) {
		if message.IsString {
			var header StillHeader
			if json.Unmarshal(message.Data, &header) == nil && header.Type == "still" {
				current = &Still{Header: header}
			}
			return
		}
		if current == nil {
			return
		}
		current.PNG = append(current.PNG, message.Data...)
		if len(current.PNG) >= current.Header.Bytes {
			v.Stills <- *current
			current = nil
		}
	})
}

func WaitOpen(ctx context.Context, channels ...*webrtc.DataChannel) error {
	for _, channel := range channels {
		for channel.ReadyState() != webrtc.DataChannelStateOpen {
			select {
			case <-ctx.Done():
				return ctx.Err()
			case <-time.After(10 * time.Millisecond):
			}
		}
	}
	return nil
}

func Candidates(sdp string) []string {
	var lines []string
	for _, line := range strings.Split(sdp, "\n") {
		if strings.HasPrefix(line, "a=candidate:") {
			lines = append(lines, strings.TrimSpace(line))
		}
	}
	return lines
}

func WithoutDelimiters(unit []byte) []byte {
	var out bytes.Buffer
	for _, nal := range bytes.Split(unit, []byte{0, 0, 0, 1}) {
		if len(nal) == 0 || nal[0]&0x1f == 9 || nal[0]&0x1f == 12 {
			continue
		}
		out.Write([]byte{0, 0, 0, 1})
		out.Write(nal)
	}
	return out.Bytes()
}

func Placeholders(candidates []string) bool {
	for _, candidate := range candidates {
		fields := strings.Fields(strings.TrimPrefix(candidate, "candidate:"))
		if len(fields) < 6 {
			continue
		}
		address, port := fields[4], fields[5]
		if !((address == "0.0.0.0" || address == "::") && port == "9") {
			return false
		}
	}
	return true
}
