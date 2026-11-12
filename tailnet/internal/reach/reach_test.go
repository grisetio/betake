package reach

import (
	"bytes"
	"context"
	"encoding/json"
	"net"
	"net/http"
	"net/http/httptest"
	"net/netip"
	"strings"
	"testing"

	"github.com/pion/webrtc/v4"
	"tailscale.com/client/tailscale/apitype"
	"tailscale.com/ipn/ipnstate"
	"tailscale.com/tailcfg"

	"live-web/tailnet/internal/rtc"
)

const host = "view.example.ts.net"

var phone = &apitype.WhoIsResponse{
	Node: &tailcfg.Node{
		StableID:     "nPhone",
		ComputedName: "phone",
		Addresses:    []netip.Prefix{netip.MustParsePrefix("127.0.0.1/32")},
	},
	UserProfile: &tailcfg.UserProfile{ID: 7},
}

func server(t *testing.T) (*Server, *bytes.Buffer) {
	t.Helper()
	conn, err := net.ListenUDP("udp4", &net.UDPAddr{IP: net.IPv4(127, 0, 0, 1)})
	if err != nil {
		t.Fatal(err)
	}
	engine := rtc.NewEngine(conn, &rtc.Sources{}, rtc.Options{IncludeLoopback: true})
	t.Cleanup(func() {
		engine.Close()
		conn.Close()
	})
	var results bytes.Buffer
	s := New(host, engine, func(context.Context, *apitype.WhoIsResponse) Path { return Path{Kind: "direct"} },
		&results, t.Logf)
	t.Cleanup(s.Close)
	return s, &results
}

func request(method, path, body string, peer *apitype.WhoIsResponse, edit func(*http.Request)) *http.Request {
	r := httptest.NewRequest(method, "https://"+host+path, strings.NewReader(body))
	if peer != nil {
		r = r.WithContext(WithPeer(r.Context(), peer))
	}
	if method == http.MethodPost {
		r.Header.Set("Origin", "https://"+host)
		r.Header.Set("Content-Type", "application/json")
	}
	if edit != nil {
		edit(r)
	}
	return r
}

func serve(s *Server, r *http.Request) *httptest.ResponseRecorder {
	w := httptest.NewRecorder()
	s.ServeHTTP(w, r)
	return w
}

func TestPageCarriesSecurityHeaders(t *testing.T) {
	s, _ := server(t)
	for _, path := range []string{"/", "/reach.js", "/reach.css"} {
		w := serve(s, request(http.MethodGet, path, "", phone, nil))
		if w.Code != http.StatusOK {
			t.Fatalf("GET %s = %d", path, w.Code)
		}
		csp := w.Header().Get("Content-Security-Policy")
		if !strings.Contains(csp, "connect-src 'self'") || !strings.Contains(csp, "default-src 'none'") {
			t.Fatalf("GET %s CSP = %q", path, csp)
		}
		if w.Header().Get("Cache-Control") != "no-store" || w.Header().Get("X-Frame-Options") != "DENY" {
			t.Fatalf("GET %s headers = %v", path, w.Header())
		}
	}
}

func TestRefusals(t *testing.T) {
	s, _ := server(t)
	cases := []struct {
		name string
		r    *http.Request
		want int
	}{
		{"wrong host", request(http.MethodGet, "/", "", phone, func(r *http.Request) { r.Host = "100.64.0.1" }), http.StatusMisdirectedRequest},
		{"no checked peer", request(http.MethodGet, "/", "", nil, nil), http.StatusForbidden},
		{"foreign origin", request(http.MethodPost, "/offer", "{}", phone, func(r *http.Request) {
			r.Header.Set("Origin", "https://elsewhere.example")
		}), http.StatusForbidden},
		{"no origin", request(http.MethodPost, "/result", "{}", phone, func(r *http.Request) { r.Header.Del("Origin") }), http.StatusForbidden},
		{"form body", request(http.MethodPost, "/offer", "a=b", phone, func(r *http.Request) {
			r.Header.Set("Content-Type", "application/x-www-form-urlencoded")
		}), http.StatusUnsupportedMediaType},
		{"not an offer", request(http.MethodPost, "/offer", `{"type":"answer","sdp":"v=0"}`, phone, nil), http.StatusBadRequest},
		{"unknown field", request(http.MethodPost, "/offer", `{"type":"offer","sdp":"v=0","x":1}`, phone, nil), http.StatusBadRequest},
		{"oversized offer", request(http.MethodPost, "/offer", `{"type":"offer","sdp":"`+strings.Repeat("a", offerBytes)+`"}`, phone, nil), http.StatusBadRequest},
		{"result not an object", request(http.MethodPost, "/result", `[1]`, phone, nil), http.StatusBadRequest},
		{"unknown path", request(http.MethodGet, "/state", "", phone, nil), http.StatusNotFound},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			if w := serve(s, c.r); w.Code != c.want {
				t.Fatalf("status = %d, want %d: %s", w.Code, c.want, w.Body)
			}
		})
	}
}

func TestResultIsWrittenWithTheDeviceName(t *testing.T) {
	s, results := server(t)
	w := serve(s, request(http.MethodPost, "/result", `{"ok":true,"network":"wifi"}`, phone, nil))
	if w.Code != http.StatusNoContent {
		t.Fatalf("status = %d", w.Code)
	}
	line, found := strings.CutPrefix(strings.TrimSpace(results.String()), "result ")
	if !found {
		t.Fatalf("results = %q", results)
	}
	var recorded map[string]any
	if err := json.Unmarshal([]byte(line), &recorded); err != nil {
		t.Fatal(err)
	}
	if recorded["device"] != "phone" || recorded["ok"] != true || recorded["network"] != "wifi" {
		t.Fatalf("recorded = %v", recorded)
	}
}

func TestOfferIsAnsweredAndProbeEchoes(t *testing.T) {
	s, _ := server(t)
	var settings webrtc.SettingEngine
	settings.SetIncludeLoopbackCandidate(true)
	settings.SetNetworkTypes([]webrtc.NetworkType{webrtc.NetworkTypeUDP4})
	client, err := webrtc.NewAPI(webrtc.WithSettingEngine(settings)).NewPeerConnection(webrtc.Configuration{})
	if err != nil {
		t.Fatal(err)
	}
	defer client.Close()
	channel, err := client.CreateDataChannel("probe", nil)
	if err != nil {
		t.Fatal(err)
	}
	messages := make(chan map[string]any, 8)
	channel.OnOpen(func() { channel.SendText(`{"type":"ping","seq":3}`) })
	channel.OnMessage(func(message webrtc.DataChannelMessage) {
		var decoded map[string]any
		json.Unmarshal(message.Data, &decoded)
		messages <- decoded
	})
	offer, err := client.CreateOffer(nil)
	if err != nil {
		t.Fatal(err)
	}
	if err := client.SetLocalDescription(offer); err != nil {
		t.Fatal(err)
	}
	body, _ := json.Marshal(offerBody{Type: "offer", SDP: offer.SDP})
	w := serve(s, request(http.MethodPost, "/offer", string(body), phone, nil))
	if w.Code != http.StatusOK {
		t.Fatalf("status = %d: %s", w.Code, w.Body)
	}
	var answer offerBody
	if err := json.Unmarshal(w.Body.Bytes(), &answer); err != nil {
		t.Fatal(err)
	}
	if err := client.SetRemoteDescription(webrtc.SessionDescription{Type: webrtc.SDPTypeAnswer, SDP: answer.SDP}); err != nil {
		t.Fatal(err)
	}
	seen := map[string]bool{}
	for !seen["pong"] || !seen["path"] {
		select {
		case message := <-messages:
			kind, _ := message["type"].(string)
			seen[kind] = true
			if kind == "pong" && message["seq"] != float64(3) {
				t.Fatalf("pong = %v", message)
			}
			if kind == "path" && message["kind"] != "direct" {
				t.Fatalf("path = %v", message)
			}
		case <-t.Context().Done():
			t.Fatal("test ended")
		}
	}
}

func TestPathOf(t *testing.T) {
	cases := []struct {
		status *ipnstate.PeerStatus
		want   Path
	}{
		{nil, Path{Kind: "unknown"}},
		{&ipnstate.PeerStatus{CurAddr: "192.0.2.1:41641", Relay: "nyc"}, Path{Kind: "direct"}},
		{&ipnstate.PeerStatus{PeerRelay: "192.0.2.2:7777:1", Relay: "nyc"}, Path{Kind: "peer-relay"}},
		{&ipnstate.PeerStatus{Relay: "nyc"}, Path{Kind: "derp", Region: "nyc"}},
		{&ipnstate.PeerStatus{}, Path{Kind: "idle"}},
	}
	for _, c := range cases {
		if got := PathOf(c.status); got != c.want {
			t.Fatalf("PathOf(%+v) = %+v, want %+v", c.status, got, c.want)
		}
	}
}
