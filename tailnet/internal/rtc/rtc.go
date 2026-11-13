package rtc

import (
	"context"
	"errors"
	"net"
	"net/netip"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/pion/ice/v4"
	"github.com/pion/interceptor/pkg/cc"
	"github.com/pion/logging"
	"github.com/pion/webrtc/v4"
)

type Sources struct {
	mu       sync.Mutex
	allowed  map[netip.Addr]int
	accepted atomic.Uint64
	dropped  atomic.Uint64
}

type Counts struct {
	Accepted uint64
	Dropped  uint64
}

func (s *Sources) Counts() Counts {
	return Counts{Accepted: s.accepted.Load(), Dropped: s.dropped.Load()}
}

func (c Counts) Since(earlier Counts) Counts {
	return Counts{Accepted: c.Accepted - earlier.Accepted, Dropped: c.Dropped - earlier.Dropped}
}

func (s *Sources) Allow(addr netip.Addr) func() {
	addr = addr.Unmap()
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.allowed == nil {
		s.allowed = map[netip.Addr]int{}
	}
	s.allowed[addr]++
	var once sync.Once
	return func() {
		once.Do(func() {
			s.mu.Lock()
			defer s.mu.Unlock()
			if s.allowed[addr]--; s.allowed[addr] <= 0 {
				delete(s.allowed, addr)
			}
		})
	}
}

func (s *Sources) Allows(addr netip.Addr) bool {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.allowed[addr.Unmap()] > 0
}

type filteredConn struct {
	net.PacketConn
	sources *Sources
}

func Filter(conn net.PacketConn, sources *Sources) net.PacketConn {
	return &filteredConn{PacketConn: conn, sources: sources}
}

func (c *filteredConn) ReadFrom(buffer []byte) (int, net.Addr, error) {
	for {
		n, addr, err := c.PacketConn.ReadFrom(buffer)
		if err != nil {
			return n, addr, err
		}
		if udp, ok := addr.(*net.UDPAddr); ok {
			if source, ok := netip.AddrFromSlice(udp.IP); ok && c.sources.Allows(source) {
				c.sources.accepted.Add(1)
				return n, addr, nil
			}
		}
		c.sources.dropped.Add(1)
	}
}

type Options struct {
	IncludeLoopback   bool
	DisconnectedAfter time.Duration
	FailedAfter       time.Duration
}

const keepaliveInterval = 2 * time.Second

type Engine struct {
	settings webrtc.SettingEngine
	quiet    logging.LoggerFactory
	dataAPI  *webrtc.API
	mux      *ice.UDPMuxDefault
	sources  *Sources
}

func NewEngine(conn net.PacketConn, sources *Sources, options Options) *Engine {
	quiet := logging.NewDefaultLoggerFactory()
	quiet.DefaultLogLevel = logging.LogLevelDisabled
	mux := ice.NewUDPMuxDefault(ice.UDPMuxParams{
		UDPConn: Filter(conn, sources),
		Logger:  quiet.NewLogger("ice"),
	})
	var settings webrtc.SettingEngine
	settings.LoggerFactory = quiet
	settings.SetICEUDPMux(mux)
	settings.SetNetworkTypes([]webrtc.NetworkType{webrtc.NetworkTypeUDP4})
	settings.SetICEMulticastDNSMode(ice.MulticastDNSModeDisabled)
	settings.SetAnsweringDTLSRole(webrtc.DTLSRoleServer)
	settings.SetDTLSInsecureSkipHelloVerify(true)
	settings.SetIncludeLoopbackCandidate(options.IncludeLoopback)
	if options.DisconnectedAfter > 0 && options.FailedAfter > 0 {
		settings.SetICETimeouts(options.DisconnectedAfter, options.FailedAfter, keepaliveInterval)
	}
	return &Engine{
		settings: settings,
		quiet:    quiet,
		dataAPI:  webrtc.NewAPI(webrtc.WithSettingEngine(settings)),
		mux:      mux,
		sources:  sources,
	}
}

func (e *Engine) Counts() Counts {
	return e.sources.Counts()
}

func (e *Engine) Close() error {
	return e.mux.Close()
}

type Session struct {
	Peer        *webrtc.PeerConnection
	Video       *Video
	Fingerprint string
	media       func() error
	release     func()
	once        sync.Once
}

type SessionOptions struct {
	OnChannel func(*webrtc.DataChannel)
	Media     *Media
}

func (s *Session) Close() error {
	var err error
	s.once.Do(func() {
		err = s.Peer.Close()
		s.release()
	})
	return err
}

var ErrNoViewerAddress = errors.New("the viewer has no IPv4 tailnet address")

func (e *Engine) Answer(
	ctx context.Context,
	offer webrtc.SessionDescription,
	viewer []netip.Addr,
	options SessionOptions,
) (*Session, webrtc.SessionDescription, error) {
	if options.Media != nil && !options.Media.valid() {
		return nil, webrtc.SessionDescription{}, ErrInvalidMedia
	}
	var releases []func()
	for _, addr := range viewer {
		if addr.Unmap().Is4() {
			releases = append(releases, e.sources.Allow(addr))
		}
	}
	if len(releases) == 0 {
		return nil, webrtc.SessionDescription{}, ErrNoViewerAddress
	}
	release := func() {
		for _, r := range releases {
			r()
		}
	}
	session, err := e.newSession(options, release)
	if err != nil {
		release()
		return nil, webrtc.SessionDescription{}, err
	}
	answer, err := e.answer(ctx, session, offer, options.OnChannel)
	if err != nil {
		session.Close()
		return nil, webrtc.SessionDescription{}, err
	}
	return session, answer, nil
}

func (e *Engine) newSession(options SessionOptions, release func()) (*Session, error) {
	stamps := &timestamps{}
	estimators := make(chan cc.BandwidthEstimator, 1)
	api, err := e.api(options, stamps, estimators)
	if err != nil {
		return nil, err
	}
	certificate, err := freshCertificate()
	if err != nil {
		return nil, err
	}
	fingerprints, err := certificate.GetFingerprints()
	if err != nil || len(fingerprints) == 0 {
		return nil, errors.New("the session certificate has no fingerprint")
	}
	peer, err := api.NewPeerConnection(webrtc.Configuration{Certificates: []webrtc.Certificate{certificate}})
	if err != nil {
		return nil, err
	}
	session := &Session{Peer: peer, Fingerprint: fingerprints[0].Value, release: release}
	if options.Media != nil {
		session.media = func() error { return session.attachVideo(options, stamps, estimators) }
	}
	return session, nil
}

func (e *Engine) Restart(ctx context.Context, session *Session, offer webrtc.SessionDescription) (webrtc.SessionDescription, error) {
	if err := session.Peer.SetRemoteDescription(withoutCandidates(offer)); err != nil {
		return webrtc.SessionDescription{}, err
	}
	return localAnswer(ctx, session.Peer)
}

func (e *Engine) answer(
	ctx context.Context,
	session *Session,
	offer webrtc.SessionDescription,
	onChannel func(*webrtc.DataChannel),
) (webrtc.SessionDescription, error) {
	if onChannel != nil {
		session.Peer.OnDataChannel(onChannel)
	}
	if err := session.Peer.SetRemoteDescription(withoutCandidates(offer)); err != nil {
		return webrtc.SessionDescription{}, err
	}
	if session.media != nil {
		if err := session.media(); err != nil {
			return webrtc.SessionDescription{}, err
		}
	}
	return localAnswer(ctx, session.Peer)
}

func localAnswer(ctx context.Context, peer *webrtc.PeerConnection) (webrtc.SessionDescription, error) {
	answer, err := peer.CreateAnswer(nil)
	if err != nil {
		return webrtc.SessionDescription{}, err
	}
	gathered := webrtc.GatheringCompletePromise(peer)
	if err := peer.SetLocalDescription(answer); err != nil {
		return webrtc.SessionDescription{}, err
	}
	select {
	case <-gathered:
	case <-ctx.Done():
		return webrtc.SessionDescription{}, ctx.Err()
	}
	local := *peer.LocalDescription()
	local.SDP = rtpComponentOnly(local.SDP)
	return local, nil
}

func withoutCandidates(description webrtc.SessionDescription) webrtc.SessionDescription {
	lines := strings.SplitAfter(description.SDP, "\n")
	kept := lines[:0]
	for _, line := range lines {
		if !strings.HasPrefix(line, "a=candidate:") {
			kept = append(kept, line)
		}
	}
	description.SDP = strings.Join(kept, "")
	return description
}

func rtpComponentOnly(sdp string) string {
	lines := strings.SplitAfter(sdp, "\n")
	kept := lines[:0]
	for _, line := range lines {
		if fields := strings.Fields(line); len(fields) > 1 && strings.HasPrefix(fields[0], "a=candidate:") && fields[1] != "1" {
			continue
		}
		kept = append(kept, line)
	}
	return strings.Join(kept, "")
}
