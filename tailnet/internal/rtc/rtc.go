package rtc

import (
	"context"
	"errors"
	"net"
	"net/netip"
	"sync"

	"github.com/pion/ice/v4"
	"github.com/pion/logging"
	"github.com/pion/webrtc/v4"
)

type Sources struct {
	mu      sync.Mutex
	allowed map[netip.Addr]int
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
				return n, addr, nil
			}
		}
	}
}

type Options struct {
	IncludeLoopback bool
}

type Engine struct {
	api     *webrtc.API
	mux     *ice.UDPMuxDefault
	sources *Sources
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
	settings.SetLite(true)
	settings.SetICEUDPMux(mux)
	settings.SetNetworkTypes([]webrtc.NetworkType{webrtc.NetworkTypeUDP4})
	settings.SetICEMulticastDNSMode(ice.MulticastDNSModeDisabled)
	settings.SetIncludeLoopbackCandidate(options.IncludeLoopback)
	return &Engine{
		api:     webrtc.NewAPI(webrtc.WithSettingEngine(settings)),
		mux:     mux,
		sources: sources,
	}
}

func (e *Engine) Close() error {
	return e.mux.Close()
}

type Session struct {
	Peer    *webrtc.PeerConnection
	release func()
	once    sync.Once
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
	onChannel func(*webrtc.DataChannel),
) (*Session, webrtc.SessionDescription, error) {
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
	peer, err := e.api.NewPeerConnection(webrtc.Configuration{})
	if err != nil {
		release()
		return nil, webrtc.SessionDescription{}, err
	}
	session := &Session{Peer: peer, release: release}
	answer, err := e.answer(ctx, peer, offer, onChannel)
	if err != nil {
		session.Close()
		return nil, webrtc.SessionDescription{}, err
	}
	return session, answer, nil
}

func (e *Engine) answer(
	ctx context.Context,
	peer *webrtc.PeerConnection,
	offer webrtc.SessionDescription,
	onChannel func(*webrtc.DataChannel),
) (webrtc.SessionDescription, error) {
	peer.OnDataChannel(onChannel)
	if err := peer.SetRemoteDescription(offer); err != nil {
		return webrtc.SessionDescription{}, err
	}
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
	return *peer.LocalDescription(), nil
}
