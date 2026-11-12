package view

import (
	"context"
	"embed"
	"encoding/json"
	"errors"
	"net/http"
	"regexp"
	"strings"
	"sync"
	"time"

	"tailscale.com/client/tailscale/apitype"

	"live-web/tailnet/internal/claim"
	"live-web/tailnet/internal/pipe"
	"live-web/tailnet/internal/reach"
	"live-web/tailnet/internal/rtc"
)

//go:embed page
var page embed.FS

const (
	ConnectBound     = 10 * time.Second
	RestartAfter     = 2 * time.Second
	StillChunkBytes  = 64 << 10
	messageBytes     = 16 << 10
	signalBytes      = 64 << 10
	answerTimeout    = 10 * time.Second
	pathInterval     = 2 * time.Second
	pathQueryTimeout = 2 * time.Second
	writeTimeout     = 5 * time.Second
)

var handoffPath = regexp.MustCompile(`^/h/([A-Za-z0-9_-]{1,128})/(.*)$`)

var assets = map[string]struct{ file, kind string }{
	"":         {"page/view.html", "text/html; charset=utf-8"},
	"view.js":  {"page/view.js", "text/javascript; charset=utf-8"},
	"view.css": {"page/view.css", "text/css; charset=utf-8"},
}

var reserved = map[string]bool{"": true, "view.js": true, "view.css": true, "ws": true, "offer": true}

type Broker interface {
	Send(message any) error
}

type Config struct {
	Host   string
	Engine *rtc.Engine
	Claims claim.Claims
	Broker Broker
	Path   func(context.Context, *apitype.WhoIsResponse) reach.Path
	Logf   func(string, ...any)
}

type Server struct {
	config   Config
	mu       sync.Mutex
	handoffs map[string]*handoff
	closed   bool
	running  sync.WaitGroup
}

func New(config Config) *Server {
	if config.Logf == nil {
		config.Logf = func(string, ...any) {}
	}
	if config.Path == nil {
		config.Path = func(context.Context, *apitype.WhoIsResponse) reach.Path { return reach.Path{Kind: "unknown"} }
	}
	return &Server{config: config, handoffs: map[string]*handoff{}}
}

func (s *Server) Link(id string) string {
	return "https://" + s.config.Host + "/h/" + id + "/"
}

func (s *Server) handoff(id string) *handoff {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.handoffs[id]
}

func (s *Server) send(message any) {
	if err := s.config.Broker.Send(message); err != nil {
		s.config.Logf("cannot reach the broker: %v", err)
	}
}

func (s *Server) Watch(ctx context.Context) {
	revoked := s.config.Claims.Revoked()
	if revoked == nil {
		return
	}
	for {
		select {
		case <-ctx.Done():
			return
		case id := <-revoked:
			if h := s.handoff(id); h != nil {
				h.release("released")
			}
		}
	}
}

func (s *Server) Close() {
	s.mu.Lock()
	s.closed = true
	handoffs := s.handoffs
	s.handoffs = map[string]*handoff{}
	s.mu.Unlock()
	for id, h := range handoffs {
		h.end("closed")
		s.config.Claims.Close(id)
	}
	s.running.Wait()
}

func (s *Server) Handle(frame pipe.Frame) error {
	switch frame.Type() {
	case "open":
		var open Open
		if err := decode(frame.Header, &open); err != nil {
			return err
		}
		s.open(open)
	case "close":
		var message Close
		if err := decode(frame.Header, &message); err != nil {
			return err
		}
		s.close(message)
	case "caps":
		var message SetCaps
		if err := decode(frame.Header, &message); err != nil {
			return err
		}
		if h := s.handoff(message.Handoff); h != nil && message.Caps.rtc().Valid() {
			h.setCaps(message.Caps)
		}
	case "control":
		var message Control
		if err := decode(frame.Header, &message); err != nil {
			return err
		}
		if h := s.handoff(message.Handoff); h != nil && json.Valid(message.Message) {
			h.control(message.Message)
		}
	case "fallback":
		var message Fallback
		if err := decode(frame.Header, &message); err != nil {
			return err
		}
		if h := s.handoff(message.Handoff); h != nil && message.Reason == FallbackNoH264 {
			h.useFrames(message.Reason)
		}
	case "media":
		var message Media
		if err := decode(frame.Header, &message); err != nil || !frame.Binary {
			return errors.New("a media frame needs a binary payload")
		}
		if h := s.handoff(message.Handoff); h != nil {
			h.media(message.Media, frame.Payload)
		}
	default:
		return errors.New("unknown broker message " + frame.Type())
	}
	return nil
}

func decode(header json.RawMessage, into any) error {
	return json.Unmarshal(header, into)
}

func (s *Server) open(open Open) {
	profile, known := profiles[open.Profile]
	switch {
	case !handoffID.MatchString(open.Handoff):
		s.send(Refused{Type: "refused", Detail: "the handoff id is not a path segment"})
		return
	case !known:
		s.send(Refused{Type: "refused", Handoff: open.Handoff, Detail: "unknown H.264 profile"})
		return
	case !open.Caps.rtc().Valid():
		s.send(Refused{Type: "refused", Handoff: open.Handoff, Detail: "the bitrate caps need 0 < min <= initial <= max"})
		return
	}
	s.mu.Lock()
	if s.closed || s.handoffs[open.Handoff] != nil {
		s.mu.Unlock()
		s.send(Refused{Type: "refused", Handoff: open.Handoff, Detail: "the handoff is already open"})
		return
	}
	h := &handoff{server: s, open: open, profile: profile, caps: open.Caps}
	s.handoffs[open.Handoff] = h
	s.mu.Unlock()
	s.config.Claims.Open(open.Handoff)
	s.send(Opened{Type: "opened", Handoff: open.Handoff, Link: s.Link(open.Handoff)})
}

var handoffID = regexp.MustCompile(`^[A-Za-z0-9_-]{1,128}$`)

func (s *Server) close(message Close) {
	s.mu.Lock()
	h := s.handoffs[message.Handoff]
	delete(s.handoffs, message.Handoff)
	s.mu.Unlock()
	if h == nil {
		return
	}
	h.end(message.Outcome)
	s.config.Claims.Close(message.Handoff)
}

func SecurityHeaders(header http.Header) {
	header.Set("Cache-Control", "no-store")
	header.Set("Referrer-Policy", "no-referrer")
	header.Set("Content-Security-Policy",
		"default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; media-src 'self'; connect-src 'self'; "+
			"base-uri 'none'; form-action 'none'; frame-ancestors 'none'")
	header.Set("X-Content-Type-Options", "nosniff")
	header.Set("X-Frame-Options", "DENY")
	header.Set("Cross-Origin-Opener-Policy", "same-origin")
	header.Set("Cross-Origin-Resource-Policy", "same-origin")
}

func (s *Server) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	SecurityHeaders(w.Header())
	if r.Host != s.config.Host {
		http.Error(w, "misdirected request", http.StatusMisdirectedRequest)
		return
	}
	if claim.PeerFrom(r.Context()) == nil {
		http.Error(w, "forbidden", http.StatusForbidden)
		return
	}
	if r.URL.Path == "/add" || strings.HasPrefix(r.URL.Path, "/add/") || strings.HasPrefix(r.URL.Path, "/register/") {
		s.config.Claims.ServeHTTP(w, r)
		return
	}
	match := handoffPath.FindStringSubmatch(r.URL.Path)
	if match == nil {
		http.NotFound(w, r)
		return
	}
	id, rest := match[1], match[2]
	h := s.handoff(id)
	if h == nil {
		http.NotFound(w, r)
		return
	}
	if !reserved[rest] {
		s.config.Claims.ServeHTTP(w, r)
		return
	}
	viewer, err := s.config.Claims.Viewer(r, id)
	if err != nil {
		if rest == "" {
			s.config.Claims.ServeHTTP(w, r)
		} else {
			http.Error(w, "forbidden", http.StatusForbidden)
		}
		return
	}
	switch {
	case rest == "ws":
		if r.Header.Get("Origin") != "https://"+s.config.Host {
			http.Error(w, "forbidden origin", http.StatusForbidden)
			return
		}
		h.connect(w, r, viewer)
	case rest == "offer":
		http.NotFound(w, r)
	case r.Method == http.MethodGet:
		s.asset(w, rest)
	default:
		http.Error(w, "method not allowed", http.StatusMethodNotAllowed)
	}
}

func (s *Server) asset(w http.ResponseWriter, name string) {
	asset := assets[name]
	body, err := page.ReadFile(asset.file)
	if err != nil {
		http.Error(w, "missing asset", http.StatusInternalServerError)
		return
	}
	w.Header().Set("Content-Type", asset.kind)
	w.Write(body)
}
