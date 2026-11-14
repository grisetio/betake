package rtc

import (
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"errors"
	"fmt"
	"sync"
	"sync/atomic"
	"time"

	"github.com/pion/interceptor"
	"github.com/pion/interceptor/pkg/cc"
	"github.com/pion/interceptor/pkg/gcc"
	"github.com/pion/rtcp"
	"github.com/pion/rtp"
	"github.com/pion/webrtc/v4"
	"github.com/pion/webrtc/v4/pkg/media"
)

const (
	videoClockRate      = 90000
	videoPayloadType    = 102
	defaultUnitDuration = time.Second / 60

	ConstrainedBaseline = "42e01f"
	ConstrainedHigh     = "640c1f"
)

type Caps struct {
	Min     int
	Initial int
	Max     int
}

func (c Caps) Clamp(bitrate int) int {
	return min(max(bitrate, c.Min), c.Max)
}

func (c Caps) Valid() bool {
	return 0 < c.Min && c.Min <= c.Initial && c.Initial <= c.Max
}

type Media struct {
	Profile     string
	Caps        Caps
	OnBitrate   func(int)
	OnKeyframe  func()
	OnFrameRate func(int)
}

var ErrInvalidMedia = errors.New("the media needs a 6-hex-digit H.264 profile and caps with 0 < min <= initial <= max")

func (m *Media) fmtp() string {
	return "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=" + m.Profile
}

func (m *Media) valid() bool {
	if len(m.Profile) != 6 || !m.Caps.Valid() {
		return false
	}
	_, err := profileBytes(m.Profile)
	return err == nil
}

func profileBytes(profile string) ([3]byte, error) {
	var out [3]byte
	if len(profile) != 6 {
		return out, fmt.Errorf("profile-level-id %q is not 6 hex digits", profile)
	}
	_, err := fmt.Sscanf(profile, "%02x%02x%02x", &out[0], &out[1], &out[2])
	return out, err
}

func SameProfile(answered, unit string) bool {
	a, errA := profileBytes(answered)
	b, errB := profileBytes(unit)
	if errA != nil || errB != nil || a[0] != b[0] {
		return false
	}
	const constrainedBaseline = 0x42
	const constraintSet1 = 0x40
	if a[0] == constrainedBaseline {
		return a[1]&constraintSet1 == b[1]&constraintSet1
	}
	return a[1] == b[1]
}

func freshCertificate() (webrtc.Certificate, error) {
	key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		return webrtc.Certificate{}, err
	}
	certificate, err := webrtc.GenerateCertificate(key)
	if err != nil {
		return webrtc.Certificate{}, err
	}
	return *certificate, nil
}

type timestamps struct {
	interceptor.NoOp
	offset atomic.Uint32
	base   atomic.Uint32
	based  atomic.Bool
	latest atomic.Uint32
	seen   atomic.Bool
}

func (t *timestamps) BindLocalStream(_ *interceptor.StreamInfo, writer interceptor.RTPWriter) interceptor.RTPWriter {
	return interceptor.RTPWriterFunc(func(header *rtp.Header, payload []byte, attributes interceptor.Attributes) (int, error) {
		if t.based.CompareAndSwap(false, true) {
			t.base.Store(header.Timestamp)
		}
		header.Timestamp = t.base.Load() + t.offset.Load()
		t.latest.Store(header.Timestamp)
		t.seen.Store(true)
		return writer.Write(header, payload, attributes)
	})
}

type timestampsFactory struct{ t *timestamps }

func (f timestampsFactory) NewInterceptor(string) (interceptor.Interceptor, error) { return f.t, nil }

type congestion struct {
	estimator cc.BandwidthEstimator
	pacer     *pacer
}

type Video struct {
	track   *webrtc.TrackLocalStaticSample
	stamps  *timestamps
	profile string
	mu      sync.Mutex
	firstUS int64
	lastUS  int64
	started bool
	gate    *keyframeGate
}

type Written struct {
	RTPTimestamp uint32
	Sent         bool
}

var (
	ErrProfileMismatch = errors.New("the unit's H.264 profile differs from the answered one")
	ErrTimeBackwards   = errors.New("the unit's composite time is before the previous unit's")
)

func (v *Video) Profile() string { return v.profile }

func (v *Video) WriteUnit(timestampUS int64, profile string, key bool, unit []byte) (Written, error) {
	if !SameProfile(v.profile, profile) {
		return Written{}, ErrProfileMismatch
	}
	v.mu.Lock()
	defer v.mu.Unlock()
	if !v.started {
		v.firstUS, v.lastUS, v.started = timestampUS, timestampUS, true
	}
	if timestampUS < v.lastUS {
		return Written{}, ErrTimeBackwards
	}
	duration := defaultUnitDuration
	if timestampUS > v.lastUS {
		duration = time.Duration(timestampUS-v.lastUS) * time.Microsecond
	}
	v.lastUS = timestampUS
	v.stamps.offset.Store(uint32(((timestampUS-v.firstUS)*videoClockRate + 500_000) / 1_000_000))
	if err := v.track.WriteSample(media.Sample{Data: unit, Duration: duration}); err != nil {
		return Written{}, err
	}
	if key {
		v.gate.sent(time.Now(), len(unit))
	}
	return Written{RTPTimestamp: v.stamps.latest.Load(), Sent: v.stamps.seen.Load()}, nil
}

func (e *Engine) api(options SessionOptions, stamps *timestamps, estimators chan<- congestion) (*webrtc.API, error) {
	if options.Media == nil {
		return e.dataAPI, nil
	}
	engine := &webrtc.MediaEngine{}
	feedback := []webrtc.RTCPFeedback{
		{Type: "nack"}, {Type: "nack", Parameter: "pli"}, {Type: "ccm", Parameter: "fir"}, {Type: "transport-cc"},
	}
	if err := engine.RegisterCodec(webrtc.RTPCodecParameters{
		RTPCodecCapability: webrtc.RTPCodecCapability{
			MimeType: webrtc.MimeTypeH264, ClockRate: videoClockRate,
			SDPFmtpLine: options.Media.fmtp(), RTCPFeedback: feedback,
		},
		PayloadType: videoPayloadType,
	}, webrtc.RTPCodecTypeVideo); err != nil {
		return nil, err
	}
	registry := &interceptor.Registry{}
	caps := options.Media.Caps
	var paced *pacer
	controller, err := cc.NewInterceptor(func() (cc.BandwidthEstimator, error) {
		paced = newPacer(caps.Initial)
		return gcc.NewSendSideBWE(
			gcc.SendSideBWEInitialBitrate(caps.Initial),
			gcc.SendSideBWEMinBitrate(caps.Min),
			gcc.SendSideBWEMaxBitrate(caps.Max),
			gcc.WithLoggerFactory(e.quiet),
			gcc.SendSideBWEPacer(paced),
		)
	})
	if err != nil {
		return nil, err
	}
	controller.OnNewPeerConnection(func(_ string, estimator cc.BandwidthEstimator) {
		select {
		case estimators <- congestion{estimator: estimator, pacer: paced}:
		default:
		}
	})
	registry.Add(controller)
	if err := webrtc.ConfigureTWCCHeaderExtensionSender(engine, registry); err != nil {
		return nil, err
	}
	if err := webrtc.ConfigureNack(engine, registry); err != nil {
		return nil, err
	}
	if err := webrtc.ConfigureRTCPReports(registry); err != nil {
		return nil, err
	}
	registry.Add(timestampsFactory{stamps})
	return webrtc.NewAPI(
		webrtc.WithSettingEngine(e.settings),
		webrtc.WithMediaEngine(engine),
		webrtc.WithInterceptorRegistry(registry),
	), nil
}

func (s *Session) attachVideo(options SessionOptions, stamps *timestamps, estimators <-chan congestion) error {
	m := options.Media
	track, err := webrtc.NewTrackLocalStaticSample(webrtc.RTPCodecCapability{
		MimeType: webrtc.MimeTypeH264, ClockRate: videoClockRate, SDPFmtpLine: m.fmtp(),
	}, "video", "betake")
	if err != nil {
		return err
	}
	sender, err := s.Peer.AddTrack(track)
	if err != nil {
		return err
	}
	gate := &keyframeGate{target: func() int { return m.Caps.Initial }}
	select {
	case c := <-estimators:
		guard := &targetGuard{current: m.Caps.Initial}
		gate.target = func() int { return m.Caps.Clamp(guard.latest()) }
		var ordered sync.Mutex
		c.estimator.OnTargetBitrateChange(func(int) {
			ordered.Lock()
			defer ordered.Unlock()
			now := time.Now()
			bitrate := guard.next(estimateOf(c.estimator.GetTargetBitrate(), c.estimator.GetStats()), c.pacer.sentBitrate(now), now)
			c.pacer.pace(bitrate)
			if m.OnBitrate != nil {
				m.OnBitrate(m.Caps.Clamp(bitrate))
			}
		})
	default:
	}
	s.Video = &Video{track: track, stamps: stamps, profile: m.Profile, gate: gate}
	go readFeedback(sender, m, gate)
	return nil
}

func readFeedback(sender *webrtc.RTPSender, m *Media, gate *keyframeGate) {
	var frameRate frameRateCap
	for {
		packets, _, err := sender.ReadRTCP()
		if err != nil {
			return
		}
		now := time.Now()
		if reportsLoss(packets) {
			frameRate.loss(now)
		}
		if rtt, measured := gate.measure(now, packets); measured && m.OnFrameRate != nil {
			if fps, changed := frameRate.observe(now, rtt); changed {
				m.OnFrameRate(fps)
			}
		}
		if m.OnKeyframe != nil && asksForKeyframe(packets) && gate.ask(now) {
			m.OnKeyframe()
		}
	}
}

func asksForKeyframe(packets []rtcp.Packet) bool {
	for _, packet := range packets {
		switch packet.(type) {
		case *rtcp.PictureLossIndication, *rtcp.FullIntraRequest:
			return true
		}
	}
	return false
}
