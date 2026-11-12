package reach

import (
	"context"
	"embed"
	"encoding/json"
	"fmt"
	"io"
	"mime"
	"net/http"
	"net/netip"
	"sync"
	"time"

	"github.com/pion/webrtc/v4"
	"tailscale.com/client/tailscale/apitype"
	"tailscale.com/ipn/ipnstate"

	"live-web/tailnet/internal/rtc"
)

//go:embed page
var page embed.FS

const (
	maxSessions      = 4
	offerBytes       = 64 << 10
	resultBytes      = 16 << 10
	probeBytes       = 256
	answerTimeout    = 10 * time.Second
	connectTimeout   = 30 * time.Second
	sessionLifetime  = 10 * time.Minute
	pathInterval     = 2 * time.Second
	pathQueryTimeout = 2 * time.Second
)

var assets = map[string]string{
	"/":          "page/index.html",
	"/reach.js":  "page/reach.js",
	"/reach.css": "page/reach.css",
}

type Path struct {
	Kind   string `json:"kind"`
	Region string `json:"region,omitempty"`
}

func PathOf(status *ipnstate.PeerStatus) Path {
	switch {
	case status == nil:
		return Path{Kind: "unknown"}
	case status.CurAddr != "":
		return Path{Kind: "direct"}
	case status.PeerRelay != "":
		return Path{Kind: "peer-relay"}
	case status.Relay != "":
		return Path{Kind: "derp", Region: status.Relay}
	}
	return Path{Kind: "idle"}
}

type peerKey struct{}

func WithPeer(ctx context.Context, peer *apitype.WhoIsResponse) context.Context {
	return context.WithValue(ctx, peerKey{}, peer)
}

func peerFrom(ctx context.Context) *apitype.WhoIsResponse {
	peer, _ := ctx.Value(peerKey{}).(*apitype.WhoIsResponse)
	if peer == nil || peer.Node == nil {
		return nil
	}
	return peer
}

type Server struct {
	host     string
	engine   *rtc.Engine
	path     func(context.Context, *apitype.WhoIsResponse) Path
	results  io.Writer
	logf     func(string, ...any)
	sessions chan struct{}
	written  sync.Mutex
	open     sync.Mutex
	live     map[*rtc.Session]struct{}
	closed   bool
	running  sync.WaitGroup
}

func New(
	host string,
	engine *rtc.Engine,
	path func(context.Context, *apitype.WhoIsResponse) Path,
	results io.Writer,
	logf func(string, ...any),
) *Server {
	return &Server{
		host:     host,
		engine:   engine,
		path:     path,
		results:  results,
		logf:     logf,
		sessions: make(chan struct{}, maxSessions),
		live:     map[*rtc.Session]struct{}{},
	}
}

func (s *Server) Close() {
	s.open.Lock()
	s.closed = true
	for session := range s.live {
		session.Close()
	}
	s.open.Unlock()
	s.running.Wait()
}

func (s *Server) track(session *rtc.Session) bool {
	s.open.Lock()
	defer s.open.Unlock()
	if s.closed {
		return false
	}
	s.live[session] = struct{}{}
	s.running.Add(1)
	return true
}

func (s *Server) untrack(session *rtc.Session) {
	s.open.Lock()
	delete(s.live, session)
	s.open.Unlock()
	s.running.Done()
}

func securityHeaders(header http.Header) {
	header.Set("Cache-Control", "no-store")
	header.Set("Referrer-Policy", "no-referrer")
	header.Set("Content-Security-Policy",
		"default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; "+
			"base-uri 'none'; form-action 'none'; frame-ancestors 'none'")
	header.Set("X-Content-Type-Options", "nosniff")
	header.Set("X-Frame-Options", "DENY")
	header.Set("Cross-Origin-Opener-Policy", "same-origin")
	header.Set("Cross-Origin-Resource-Policy", "same-origin")
}

func (s *Server) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	securityHeaders(w.Header())
	if r.Host != s.host {
		http.Error(w, "misdirected request", http.StatusMisdirectedRequest)
		return
	}
	peer := peerFrom(r.Context())
	if peer == nil {
		http.Error(w, "forbidden", http.StatusForbidden)
		return
	}
	if asset, ok := assets[r.URL.Path]; ok && r.Method == http.MethodGet {
		s.asset(w, asset)
		return
	}
	if r.Method != http.MethodPost || (r.URL.Path != "/offer" && r.URL.Path != "/result") {
		http.NotFound(w, r)
		return
	}
	if r.Header.Get("Origin") != "https://"+s.host {
		http.Error(w, "forbidden origin", http.StatusForbidden)
		return
	}
	if media, _, err := mime.ParseMediaType(r.Header.Get("Content-Type")); err != nil || media != "application/json" {
		http.Error(w, "expected JSON", http.StatusUnsupportedMediaType)
		return
	}
	if r.URL.Path == "/offer" {
		s.offer(w, r, peer)
	} else {
		s.result(w, r, peer)
	}
}

func (s *Server) asset(w http.ResponseWriter, name string) {
	body, err := page.ReadFile(name)
	if err != nil {
		http.Error(w, "missing asset", http.StatusInternalServerError)
		return
	}
	types := map[string]string{
		"page/index.html": "text/html; charset=utf-8",
		"page/reach.js":   "text/javascript; charset=utf-8",
		"page/reach.css":  "text/css; charset=utf-8",
	}
	w.Header().Set("Content-Type", types[name])
	w.Write(body)
}

type offerBody struct {
	Type string `json:"type"`
	SDP  string `json:"sdp"`
}

func (s *Server) offer(w http.ResponseWriter, r *http.Request, peer *apitype.WhoIsResponse) {
	var body offerBody
	decoder := json.NewDecoder(http.MaxBytesReader(w, r.Body, offerBytes))
	decoder.DisallowUnknownFields()
	if err := decoder.Decode(&body); err != nil || body.Type != "offer" || body.SDP == "" {
		http.Error(w, "expected an SDP offer", http.StatusBadRequest)
		return
	}
	select {
	case s.sessions <- struct{}{}:
	default:
		http.Error(w, "too many sessions", http.StatusServiceUnavailable)
		return
	}
	var addresses []netip.Addr
	for _, prefix := range peer.Node.Addresses {
		addresses = append(addresses, prefix.Addr())
	}
	ctx, cancel := context.WithTimeout(r.Context(), answerTimeout)
	defer cancel()
	session, answer, err := s.engine.Answer(ctx,
		webrtc.SessionDescription{Type: webrtc.SDPTypeOffer, SDP: body.SDP},
		addresses,
		rtc.SessionOptions{OnChannel: func(channel *webrtc.DataChannel) { s.probe(peer, channel) }},
	)
	if err != nil {
		<-s.sessions
		http.Error(w, "cannot answer the offer", http.StatusBadRequest)
		return
	}
	if !s.track(session) {
		session.Close()
		<-s.sessions
		http.Error(w, "shutting down", http.StatusServiceUnavailable)
		return
	}
	go s.supervise(peer, session)
	w.Header().Set("Content-Type", "application/json")
	json.NewEncoder(w).Encode(offerBody{Type: answer.Type.String(), SDP: answer.SDP})
}

func (s *Server) supervise(peer *apitype.WhoIsResponse, session *rtc.Session) {
	defer s.untrack(session)
	defer func() { <-s.sessions }()
	defer session.Close()
	states := make(chan webrtc.PeerConnectionState, 16)
	session.Peer.OnConnectionStateChange(func(state webrtc.PeerConnectionState) {
		select {
		case states <- state:
		default:
		}
	})
	if state := session.Peer.ConnectionState(); state == webrtc.PeerConnectionStateClosed {
		return
	}
	device := peer.Node.ComputedName
	before := s.engine.Counts()
	defer func() {
		counts := s.engine.Counts().Since(before)
		s.logf("session from %s: %d datagrams accepted, %d dropped from other sources", device, counts.Accepted, counts.Dropped)
	}()
	s.logf("session from %s: answered", device)
	connect := time.NewTimer(connectTimeout)
	defer connect.Stop()
	lifetime := time.NewTimer(sessionLifetime)
	defer lifetime.Stop()
	for {
		select {
		case state := <-states:
			s.logf("session from %s: %s", device, state)
			switch state {
			case webrtc.PeerConnectionStateConnected:
				connect.Stop()
			case webrtc.PeerConnectionStateFailed, webrtc.PeerConnectionStateClosed:
				return
			}
		case <-connect.C:
			s.logf("session from %s: not connected after %s", device, connectTimeout)
			return
		case <-lifetime.C:
			s.logf("session from %s: ended after %s", device, sessionLifetime)
			return
		}
	}
}

type probeMessage struct {
	Type string `json:"type"`
	Seq  int    `json:"seq"`
}

type pathMessage struct {
	Type string `json:"type"`
	Path
}

func (s *Server) probe(peer *apitype.WhoIsResponse, channel *webrtc.DataChannel) {
	if channel.Label() != "probe" {
		channel.Close()
		return
	}
	stop := make(chan struct{})
	var once sync.Once
	channel.OnClose(func() { once.Do(func() { close(stop) }) })
	channel.OnOpen(func() {
		go func() {
			ticker := time.NewTicker(pathInterval)
			defer ticker.Stop()
			for {
				ctx, cancel := context.WithTimeout(context.Background(), pathQueryTimeout)
				message, _ := json.Marshal(pathMessage{Type: "path", Path: s.path(ctx, peer)})
				cancel()
				if channel.SendText(string(message)) != nil {
					return
				}
				select {
				case <-ticker.C:
				case <-stop:
					return
				}
			}
		}()
	})
	channel.OnMessage(func(message webrtc.DataChannelMessage) {
		var ping probeMessage
		if !message.IsString || len(message.Data) > probeBytes ||
			json.Unmarshal(message.Data, &ping) != nil || ping.Type != "ping" {
			return
		}
		reply, _ := json.Marshal(probeMessage{Type: "pong", Seq: ping.Seq})
		channel.SendText(string(reply))
	})
}

func (s *Server) result(w http.ResponseWriter, r *http.Request, peer *apitype.WhoIsResponse) {
	var result map[string]any
	if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, resultBytes)).Decode(&result); err != nil || result == nil {
		http.Error(w, "expected a JSON object", http.StatusBadRequest)
		return
	}
	result["device"] = peer.Node.ComputedName
	if peer.Node.Hostinfo.Valid() {
		result["device_os"] = peer.Node.Hostinfo.OS()
	}
	line, err := json.Marshal(result)
	if err != nil {
		http.Error(w, "cannot record the result", http.StatusBadRequest)
		return
	}
	s.written.Lock()
	fmt.Fprintf(s.results, "result %s\n", line)
	s.written.Unlock()
	w.WriteHeader(http.StatusNoContent)
}
