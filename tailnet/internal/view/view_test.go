package view_test

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"net/http"
	"net/http/httptest"
	"net/netip"
	"strings"
	"testing"
	"time"

	"github.com/coder/websocket"
	"github.com/pion/webrtc/v4"
	"tailscale.com/client/tailscale/apitype"
	"tailscale.com/tailcfg"

	"betake/tailnet/internal/media"
	"betake/tailnet/internal/media/mediatest"
	"betake/tailnet/internal/pipe"
	"betake/tailnet/internal/rtc"
	"betake/tailnet/internal/rtc/rtctest"
	"betake/tailnet/internal/view"
	"betake/tailnet/internal/view/viewtest"
)

const (
	host       = "view.example.ts.net"
	origin     = "https://" + host
	handoffID  = "h_3f9a"
	viewerNode = tailcfg.StableNodeID("nViewer")
	otherNode  = tailcfg.StableNodeID("nOther")
)

var loopback = netip.MustParseAddr("127.0.0.1")

func peer(node tailcfg.StableNodeID) *apitype.WhoIsResponse {
	return &apitype.WhoIsResponse{Node: &tailcfg.Node{
		StableID: node, ComputedName: string(node),
		Addresses: []netip.Prefix{netip.PrefixFrom(loopback, 32)},
	}}
}

type fixture struct {
	t      *testing.T
	broker *viewtest.Broker
	server *view.Server
	http   *httptest.Server
	node   tailcfg.StableNodeID
	udp    *rtctest.Cut
}

func start(t *testing.T) *fixture {
	t.Helper()
	return startWith(t, rtc.Options{IncludeLoopback: true})
}

func startWith(t *testing.T, options rtc.Options) *fixture {
	t.Helper()
	conn, err := net.ListenUDP("udp4", &net.UDPAddr{IP: net.IPv4(127, 0, 0, 1)})
	if err != nil {
		t.Fatal(err)
	}
	cut := rtctest.Cuttable(conn)
	engine := rtc.NewEngine(cut, &rtc.Sources{}, options)
	t.Cleanup(func() {
		rtctest.Within(t, "closing the engine", func() error {
			engine.Close()
			return nil
		})
	})
	f := &fixture{t: t, broker: viewtest.NewBroker(), node: viewerNode, udp: cut}
	f.server = view.New(view.Config{Host: host, Engine: engine, Broker: f.broker})
	f.http = httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		f.server.ServeHTTP(w, r.WithContext(view.WithPeer(r.Context(), peer(f.node))))
	}))
	t.Cleanup(func() {
		rtctest.Within(t, "closing the view server", func() error {
			f.server.Close()
			return nil
		})
		rtctest.Within(t, "closing the HTTP server", func() error {
			f.http.Close()
			return nil
		})
	})
	return f
}

func (f *fixture) handle(header any, payload []byte) {
	f.t.Helper()
	data, err := json.Marshal(header)
	if err != nil {
		f.t.Fatal(err)
	}
	if err := f.server.Handle(pipe.Frame{Header: data, Payload: payload, Binary: payload != nil}); err != nil {
		f.t.Fatal(err)
	}
}

func openMessage(id string) view.Open {
	return view.Open{
		Type: "open", Handoff: id, Site: "bank.example", Reason: "Sign in", NamedKeys: []string{"Enter"},
		Profile: "constrained-baseline", Caps: view.Caps{Min: 100_000, Initial: 1_000_000, Max: 4_000_000}, PathPoints: 128,
	}
}

func (f *fixture) open(id string) {
	f.t.Helper()
	f.handle(openMessage(id), nil)
	opened := f.broker.Await(f.t, "opened")
	if opened["handoff"] != id || opened["link"] != "https://"+host+"/h/"+id+"/" {
		f.t.Fatalf("opened = %v", opened)
	}
}

func (f *fixture) media(id string, header json.RawMessage, payload []byte) {
	f.t.Helper()
	f.handle(view.Media{Type: "media", Handoff: id, Media: header}, payload)
}

func (f *fixture) dial(id string, options rtctest.Options) (*viewtest.Client, error) {
	return f.dialAs(id, "", options)
}

func (f *fixture) dialAs(id, viewer string, options rtctest.Options) (*viewtest.Client, error) {
	return viewtest.Connect(f.t, viewtest.Dial{
		URL:     "ws" + strings.TrimPrefix(f.http.URL, "http") + "/h/" + id + "/ws",
		Host:    host,
		Origin:  origin,
		Options: options,
		Viewer:  viewer,
	})
}

func (f *fixture) connect(id string, options rtctest.Options) *viewtest.Client {
	f.t.Helper()
	client, err := f.dial(id, options)
	if err != nil {
		f.t.Fatal(err)
	}
	return client
}

func (f *fixture) request(method, path string, header http.Header) *httptest.ResponseRecorder {
	request := httptest.NewRequest(method, "https://"+host+path, nil)
	for key, values := range header {
		request.Header[key] = values
	}
	recorder := httptest.NewRecorder()
	f.server.ServeHTTP(recorder, request.WithContext(view.WithPeer(request.Context(), peer(f.node))))
	return recorder
}

func checkNeverCachedReferredOrFramed(t *testing.T, what string, header http.Header) {
	t.Helper()
	for name, want := range map[string]string{
		"Cache-Control":   "no-store",
		"Referrer-Policy": "no-referrer",
		"X-Frame-Options": "DENY",
	} {
		if got := header.Get(name); got != want {
			t.Errorf("%s: %s = %q, want %q", what, name, got, want)
		}
	}
	if policy := header.Get("Content-Security-Policy"); !strings.Contains(policy, "frame-ancestors 'none'") {
		t.Errorf("%s: policy %q lets the page be framed", what, policy)
	}
}

func TestTheLinkOpensTheViewForACheckedPeerWithNoSecondFactor(t *testing.T) {
	f := start(t)
	f.open(handoffID)
	wrongHost := httptest.NewRequest(http.MethodGet, "https://other.example.ts.net/h/"+handoffID+"/", nil)
	recorder := httptest.NewRecorder()
	f.server.ServeHTTP(recorder, wrongHost.WithContext(view.WithPeer(wrongHost.Context(), peer(viewerNode))))
	if recorder.Code != http.StatusMisdirectedRequest {
		t.Fatalf("wrong host: %d", recorder.Code)
	}
	checkNeverCachedReferredOrFramed(t, "wrong host", recorder.Header())
	recorder = httptest.NewRecorder()
	f.server.ServeHTTP(recorder, httptest.NewRequest(http.MethodGet, "https://"+host+"/h/"+handoffID+"/", nil))
	if recorder.Code != http.StatusForbidden {
		t.Fatalf("no peer: %d", recorder.Code)
	}
	for _, check := range []struct {
		path   string
		origin string
		code   int
		kind   string
	}{
		{path: "/add", code: 404},
		{path: "/register/token", code: 404},
		{path: "/", code: 404},
		{path: "/h/", code: 404},
		{path: "/h/unknown/", code: 404},
		{path: "/h/unknown/ws", code: 404},
		{path: "/h/" + handoffID, code: 404},
		{path: "/h/" + handoffID + "/", code: 200, kind: "text/html; charset=utf-8"},
		{path: "/h/" + handoffID + "/view.js", code: 200, kind: "text/javascript; charset=utf-8"},
		{path: "/h/" + handoffID + "/input.js", code: 200, kind: "text/javascript; charset=utf-8"},
		{path: "/h/" + handoffID + "/view.css", code: 200, kind: "text/css; charset=utf-8"},
		{path: "/h/" + handoffID + "/offer", code: 404},
		{path: "/h/" + handoffID + "/release", code: 404},
		{path: "/h/" + handoffID + "/devices", code: 404},
		{path: "/h/" + handoffID + "/ws", code: 403},
		{path: "/h/" + handoffID + "/ws", origin: "https://evil.example", code: 403},
	} {
		header := http.Header{}
		if check.origin != "" {
			header.Set("Origin", check.origin)
		}
		recorder := f.request(http.MethodGet, check.path, header)
		if recorder.Code != check.code {
			t.Errorf("%s: %d, want %d", check.path, recorder.Code, check.code)
		}
		if check.kind != "" && recorder.Header().Get("Content-Type") != check.kind {
			t.Errorf("%s: content type %q", check.path, recorder.Header().Get("Content-Type"))
		}
		policy := recorder.Header().Get("Content-Security-Policy")
		if !strings.Contains(policy, "connect-src 'self'") || !strings.Contains(policy, "default-src 'none'") {
			t.Errorf("%s: policy %q", check.path, policy)
		}
		if recorder.Header().Get("Set-Cookie") != "" {
			t.Errorf("%s: set a cookie", check.path)
		}
		checkNeverCachedReferredOrFramed(t, check.path, recorder.Header())
	}
	page := f.request(http.MethodGet, "/h/"+handoffID+"/", nil).Body.String()
	if !strings.Contains(page, `src="view.js"`) || !strings.Contains(page, `src="input.js"`) || strings.Contains(page, "devices") || strings.Contains(page, "release") {
		t.Fatalf("view page = %s", page)
	}
	client := watchedWebRTC(t, f)
	if client.Handoff["site"] != "bank.example" {
		t.Fatalf("handoff = %v", client.Handoff)
	}
}

func TestOpenRefusesBadHandoffs(t *testing.T) {
	f := start(t)
	f.open(handoffID)
	for _, open := range []view.Open{
		func() view.Open { o := openMessage("../etc"); return o }(),
		func() view.Open { o := openMessage("h_profile"); o.Profile = "high"; return o }(),
		func() view.Open { o := openMessage("h_caps"); o.Caps.Min = 0; return o }(),
		func() view.Open { o := openMessage("h_order"); o.Caps.Initial = o.Caps.Max + 1; return o }(),
		openMessage(handoffID),
	} {
		f.handle(open, nil)
		refused := f.broker.Await(t, "refused")
		if refused["detail"] == "" {
			t.Fatalf("refused without detail: %v", refused)
		}
	}
	for _, id := range []string{"h_profile", "h_caps", "h_order"} {
		if recorder := f.request(http.MethodGet, "/h/"+id+"/", nil); recorder.Code != http.StatusNotFound {
			t.Fatalf("%s was opened: %d", id, recorder.Code)
		}
	}
}

func TestOpenRefusesAHandoffWhosePathsHoldNoPoints(t *testing.T) {
	f := start(t)
	for _, points := range []int{0, -1} {
		id := fmt.Sprintf("h_points%d", -points)
		open := openMessage(id)
		open.PathPoints = points
		f.handle(open, nil)
		refused := f.broker.Await(t, "refused")
		if refused["handoff"] != id || refused["detail"] != "a path needs at least one point" {
			t.Fatalf("path_points %d: refused = %v", points, refused)
		}
		if recorder := f.request(http.MethodGet, "/h/"+id+"/", nil); recorder.Code != http.StatusNotFound {
			t.Fatalf("path_points %d was opened: %d", points, recorder.Code)
		}
	}
}

func awaitInputs(t *testing.T, broker *viewtest.Broker, count int) {
	t.Helper()
	for want := range count {
		message := broker.Await(t, "input")
		var input struct{ Seq int }
		if err := json.Unmarshal([]byte(message["message"].(string)), &input); err != nil {
			t.Fatal(err)
		}
		if input.Seq != want || message["handoff"] != handoffID {
			t.Fatalf("input %d arrived as %v", want, message)
		}
	}
}

func sendInputs(t *testing.T, client *viewtest.Client, count int) {
	t.Helper()
	for seq := range count {
		if err := client.Send(fmt.Sprintf(`{"type":"pointer","action":"move","x":%d,"y":2,"seq":%d}`, seq, seq)); err != nil {
			t.Fatal(err)
		}
	}
}

func pastesTheLongestText(t *testing.T, client *viewtest.Client, broker *viewtest.Broker) {
	t.Helper()
	paste, err := json.Marshal(map[string]string{"type": "paste", "text": strings.Repeat("\U0001F511", view.MaxPasteChars)})
	if err != nil {
		t.Fatal(err)
	}
	if err := client.Send(string(paste)); err != nil {
		t.Fatal(err)
	}
	if message := broker.Await(t, "input"); message["message"] != string(paste) || message["handoff"] != handoffID {
		t.Fatalf("a paste of %d bytes arrived as %d bytes", len(paste), len(fmt.Sprint(message["message"])))
	}
}

func watchedWebRTC(t *testing.T, f *fixture) *viewtest.Client {
	t.Helper()
	return watchedAs(t, f, "")
}

func watchedAs(t *testing.T, f *fixture, viewer string) *viewtest.Client {
	t.Helper()
	client, err := f.dialAs(handoffID, viewer, rtctest.Options{})
	if err != nil {
		t.Fatal(err)
	}
	if transport := client.Start(false); transport != view.TransportWebRTC {
		t.Fatalf("transport = %s", transport)
	}
	if viewer := f.broker.Await(t, "viewer"); viewer["transport"] != view.TransportWebRTC {
		t.Fatalf("viewer = %v", viewer)
	}
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	if err := rtctest.WaitOpen(ctx, client.RTC.Input, client.RTC.Control, client.RTC.StillChan); err != nil {
		t.Fatal(err)
	}
	return client
}

func TestWebRTCViewerReceivesUnitsStillsAndSendsInputInOrder(t *testing.T) {
	f := start(t)
	f.open(handoffID)
	client := watchedWebRTC(t, f)
	if client.Handoff["site"] != "bank.example" || client.Handoff["connect_ms"].(float64) != float64(view.ConnectBound.Milliseconds()) {
		t.Fatalf("handoff = %v", client.Handoff)
	}
	sendInputs(t, client, 50)
	awaitInputs(t, f.broker, 50)
	pastesTheLongestText(t, client, f.broker)
	if err := client.RTC.Control.SendText(`{"type":"report","composites":3}`); err != nil {
		t.Fatal(err)
	}
	if report := f.broker.Await(t, "report"); report["message"] != `{"type":"report","composites":3}` {
		t.Fatalf("report = %v", report)
	}
	units := mediatest.Units(1)
	for _, unit := range units {
		f.media(handoffID, unit.Header, unit.Payload)
	}
	geometry := client.Await("geometry")
	if geometry["device_pixel_ratio"] != float64(mediatest.FixturePixelRatio) ||
		geometry["frame"].(map[string]any)["width"] != float64(mediatest.FixtureWidth) ||
		geometry["source"].(map[string]any)["width"] != float64(2*mediatest.FixtureWidth) {
		t.Fatalf("geometry = %v", geometry)
	}
	rtpOf := map[int]uint32{}
	deadline := time.After(10 * time.Second)
	for len(rtpOf) < len(units)-1 {
		select {
		case sample := <-client.RTC.Samples:
			for i, unit := range units {
				if bytes.Equal(sample.Data, rtctest.WithoutDelimiters(unit.Payload)) {
					rtpOf[i+1] = sample.RTPTimestamp
				}
			}
		case <-deadline:
			t.Fatalf("received %d of %d units", len(rtpOf), len(units)-1)
		}
	}
	if uint32(geometry["rtp"].(float64)) != rtpOf[1] {
		t.Fatalf("geometry rtp %v, first unit %d", geometry["rtp"], rtpOf[1])
	}
	rect := media.Rect{X: 10, Y: 20, Width: 40, Height: 30}
	header, png := mediatest.Still(1, 6, rect, 7)
	f.media(handoffID, header, png)
	select {
	case still := <-client.RTC.Stills:
		if !bytes.Equal(still.PNG, png) || still.Header.Composite != 6 || still.Header.RTP != rtpOf[6] ||
			still.Header.X != rect.X || still.Header.Width != rect.Width {
			t.Fatalf("still = %+v, rtp of composite 6 = %d", still.Header, rtpOf[6])
		}
	case <-time.After(10 * time.Second):
		t.Fatal("no still")
	}
	awaitKeyframeRequest(t, f.broker, client.RTC)
	f.handle(view.Control{Type: "control", Handoff: handoffID, Message: json.RawMessage(`{"type":"focus","editable":true}`)}, nil)
	if control := client.Await("control"); control["message"].(map[string]any)["type"] != "focus" {
		t.Fatalf("control = %v", control)
	}
	f.handle(view.Close{Type: "close", Handoff: handoffID, Outcome: "taken_back"}, nil)
	if ended := client.Await("ended"); ended["outcome"] != "taken_back" {
		t.Fatalf("ended = %v", ended)
	}
	if status := client.Closed(t); status != websocket.StatusNormalClosure {
		t.Fatalf("close status %d", status)
	}
	f.broker.Await(t, "viewer_gone")
	if recorder := f.request(http.MethodGet, "/h/"+handoffID+"/", nil); recorder.Code != http.StatusNotFound {
		t.Fatalf("the view stayed open after close: %d", recorder.Code)
	}
}

func TestBlockedWebRTCFallsBackAndTellsOnlyTheBroker(t *testing.T) {
	f := start(t)
	f.open(handoffID)
	client := f.connect(handoffID, rtctest.Options{NoCandidates: true})
	if transport := client.Start(false); transport != view.TransportWebSocket {
		t.Fatalf("transport = %s", transport)
	}
	fallback := f.broker.Await(t, "fallback")
	if fallback["reason"] != view.FallbackNoCandidates || fallback["handoff"] != handoffID {
		t.Fatalf("fallback = %v", fallback)
	}
	if viewer := f.broker.Await(t, "viewer"); viewer["transport"] != view.TransportWebSocket {
		t.Fatalf("viewer = %v", viewer)
	}
	sendInputs(t, client, 50)
	awaitInputs(t, f.broker, 50)
	pastesTheLongestText(t, client, f.broker)
	jpeg := append([]byte{0xff, 0xd8, 0xff, 0xe0}, bytes.Repeat([]byte{1}, 64)...)
	f.media(handoffID, json.RawMessage(`{"type":"frame","codec":"jpeg","width":640,"height":480}`), jpeg)
	select {
	case frame := <-client.Frames:
		if frame.Width != 640 || frame.Height != 480 || !bytes.Equal(frame.JPEG, jpeg) {
			t.Fatalf("frame %dx%d", frame.Width, frame.Height)
		}
	case <-time.After(10 * time.Second):
		t.Fatal("no fallback frame")
	}
	units := mediatest.Units(1)
	f.media(handoffID, units[0].Header, units[0].Payload)
	f.handle(view.Control{Type: "control", Handoff: handoffID, Message: json.RawMessage(`{"type":"focus","editable":false}`)}, nil)
	client.Await("control")
	f.handle(view.Close{Type: "close", Handoff: handoffID, Outcome: "timed_out"}, nil)
	client.Await("ended")
	for _, message := range client.Seen() {
		if viewtest.Mentions(message, "fallback", view.FallbackNoCandidates, view.FallbackICETimeout, "websocket", "geometry") {
			t.Fatalf("the view was told %v", message)
		}
	}
}

func TestICETimeoutIsAFallbackReason(t *testing.T) {
	f := start(t)
	f.open(handoffID)
	client := f.connect(handoffID, rtctest.Options{})
	client.Signal(map[string]string{"type": "fallback", "reason": "because"})
	client.FallBack(view.FallbackICETimeout)
	if fallback := f.broker.Await(t, "fallback"); fallback["reason"] != view.FallbackICETimeout {
		t.Fatalf("fallback = %v", fallback)
	}
	client.Signal(map[string]string{"type": "offer", "sdp": "v=0"})
	select {
	case message := <-f.broker.Messages:
		if message["type"] != "viewer" {
			t.Fatalf("after fallback the broker got %v", message)
		}
	case <-time.After(time.Second):
	}
}

func TestABrowserWithoutH264MovesItsViewersToFramesAndTellsOnlyTheBroker(t *testing.T) {
	f := start(t)
	f.open(handoffID)
	client := watchedWebRTC(t, f)
	f.handle(view.Fallback{Type: "fallback", Handoff: handoffID, Reason: view.FallbackNoH264}, nil)
	client.Await("frames")
	if fallback := f.broker.Await(t, "fallback"); fallback["reason"] != view.FallbackNoH264 {
		t.Fatalf("fallback = %v", fallback)
	}
	if viewer := f.broker.Await(t, "viewer"); viewer["transport"] != view.TransportWebSocket {
		t.Fatalf("viewer = %v", viewer)
	}
	jpeg := append([]byte{0xff, 0xd8, 0xff, 0xe0}, bytes.Repeat([]byte{1}, 64)...)
	f.media(handoffID, json.RawMessage(`{"type":"frame","codec":"jpeg","width":640,"height":480}`), jpeg)
	select {
	case frame := <-client.Frames:
		if !bytes.Equal(frame.JPEG, jpeg) {
			t.Fatalf("frame %dx%d", frame.Width, frame.Height)
		}
	case <-time.After(10 * time.Second):
		t.Fatal("no frame after the switch")
	}
	sendInputs(t, client, 5)
	awaitInputs(t, f.broker, 5)

	again := f.connect(handoffID, rtctest.Options{})
	client.Await("replaced")
	f.broker.Await(t, "viewer_gone")
	if again.Handoff["frames"] != true {
		t.Fatalf("handoff = %v", again.Handoff)
	}
	if viewer := f.broker.Await(t, "viewer"); viewer["transport"] != view.TransportWebSocket {
		t.Fatalf("viewer = %v", viewer)
	}
	for _, seen := range [][]map[string]any{client.Seen(), again.Seen()} {
		for _, message := range seen {
			if viewtest.Mentions(message, "fallback", view.FallbackNoH264, "websocket") {
				t.Fatalf("the view was told %v", message)
			}
		}
	}
}

func TestOnlyTheMissingEncoderComesFromTheBroker(t *testing.T) {
	f := start(t)
	f.open(handoffID)
	client := watchedWebRTC(t, f)
	f.handle(view.Fallback{Type: "fallback", Handoff: handoffID, Reason: view.FallbackICETimeout}, nil)
	f.handle(view.Fallback{Type: "fallback", Handoff: "other", Reason: view.FallbackNoH264}, nil)
	select {
	case message := <-f.broker.Messages:
		t.Fatalf("the broker got %v", message)
	case <-time.After(300 * time.Millisecond):
	}
	for _, message := range client.Seen() {
		if message["type"] == "frames" {
			t.Fatalf("the view was switched: %v", message)
		}
	}
}

func TestANewerViewerReplacesTheEarlierOne(t *testing.T) {
	f := start(t)
	f.open(handoffID)
	earlier := watchedWebRTC(t, f)
	newer := watchedWebRTC(t, f)
	earlier.Await("replaced")
	if status := earlier.Closed(t); status != 4002 {
		t.Fatalf("close status %d", status)
	}
	sendInputs(t, newer, 5)
	awaitInputs(t, f.broker, 5)
	f.handle(view.Close{Type: "close", Handoff: handoffID, Outcome: "taken_back"}, nil)
	if ended := newer.Await("ended"); ended["outcome"] != "taken_back" {
		t.Fatalf("ended = %v", ended)
	}
	for _, message := range earlier.Seen() {
		if message["type"] == "ended" {
			t.Fatalf("the replaced viewer was told %v", message)
		}
	}
}

func TestAViewerArrivingAfterTheEndIsTurnedAway(t *testing.T) {
	f := start(t)
	f.open(handoffID)
	f.handle(view.Close{Type: "close", Handoff: handoffID, Outcome: "taken_back"}, nil)
	var gone *viewtest.StatusError
	if _, err := f.dial(handoffID, rtctest.Options{}); !errors.As(err, &gone) || gone.Code != http.StatusNotFound {
		t.Fatalf("a viewer reached an ended handoff: %v", err)
	}
}

func TestICERestartKeepsTheSession(t *testing.T) {
	f := start(t)
	f.open(handoffID)
	client := watchedWebRTC(t, f)
	before := ufrag(client.RTC.Peer.RemoteDescription().SDP)
	client.Restart()
	if after := ufrag(client.RTC.Peer.RemoteDescription().SDP); after == before || after == "" {
		t.Fatalf("ICE credentials did not change: %q", after)
	}
	deadline := time.Now().Add(10 * time.Second)
	for client.RTC.Peer.ICEConnectionState() != webrtc.ICEConnectionStateConnected &&
		client.RTC.Peer.ICEConnectionState() != webrtc.ICEConnectionStateCompleted {
		if time.Now().After(deadline) {
			t.Fatalf("ICE %v after restart", client.RTC.Peer.ICEConnectionState())
		}
		time.Sleep(20 * time.Millisecond)
	}
	sendInputs(t, client, 10)
	awaitInputs(t, f.broker, 10)
	for _, message := range drain(f.broker) {
		if message["type"] == "viewer_gone" || message["type"] == "fallback" {
			t.Fatalf("restart ended the session: %v", message)
		}
	}
}

func ufrag(sdp string) string {
	for _, line := range strings.Split(sdp, "\n") {
		if strings.HasPrefix(line, "a=ice-ufrag:") {
			return strings.TrimSpace(strings.TrimPrefix(line, "a=ice-ufrag:"))
		}
	}
	return ""
}

func drain(broker *viewtest.Broker) []map[string]any {
	var messages []map[string]any
	for {
		select {
		case message := <-broker.Messages:
			messages = append(messages, message)
		default:
			return messages
		}
	}
}

func TestARestartAfterTheServerDroppedThePeerEndsWithWorkingInput(t *testing.T) {
	f := startWith(t, rtc.Options{IncludeLoopback: true, DisconnectedAfter: 300 * time.Millisecond, FailedAfter: 700 * time.Millisecond})
	f.open(handoffID)
	client := watchedWebRTC(t, f)
	sendInputs(t, client, 3)
	awaitInputs(t, f.broker, 3)
	f.udp.Set(true)
	f.broker.Await(t, "viewer_gone")
	f.udp.Set(false)
	client.Recover()
	f.broker.Await(t, "viewer")
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	if err := rtctest.WaitOpen(ctx, client.RTC.Input); err != nil {
		t.Fatal(err)
	}
	sendInputs(t, client, 5)
	awaitInputs(t, f.broker, 5)
}

const (
	viewerA = "0123456789abcdef0123456789abcdef"
	viewerB = "fedcba9876543210fedcba9876543210"
)

func TestTheSameViewerReconnectingResumesWithoutBeingReplaced(t *testing.T) {
	f := start(t)
	f.open(handoffID)
	earlier := watchedAs(t, f, viewerA)
	resumed := watchedAs(t, f, viewerA)
	if status := earlier.Closed(t); status == 4002 {
		t.Fatalf("the resumed viewer's earlier socket closed with %d", status)
	}
	for _, message := range earlier.Seen() {
		if message["type"] == "replaced" {
			t.Fatalf("the resumed viewer was told %v", message)
		}
	}
	sendInputs(t, resumed, 5)
	awaitInputs(t, f.broker, 5)
	again := watchedAs(t, f, viewerA)
	sendInputs(t, again, 3)
	awaitInputs(t, f.broker, 3)
}

func TestAnotherViewerReplacesAndTheSupersededOneIsRefused(t *testing.T) {
	f := start(t)
	f.open(handoffID)
	earlier := watchedAs(t, f, viewerA)
	newer := watchedAs(t, f, viewerB)
	earlier.Await("replaced")
	if status := earlier.Closed(t); status != 4002 {
		t.Fatalf("close status %d", status)
	}
	drain(f.broker)
	stale, err := f.dialAs(handoffID, viewerA, rtctest.Options{})
	if err == nil {
		t.Fatalf("the superseded viewer was let back in: %v", stale.Handoff)
	}
	refused, _, err := websocket.Dial(context.Background(), "ws"+strings.TrimPrefix(f.http.URL, "http")+"/h/"+handoffID+"/ws?viewer="+viewerA,
		&websocket.DialOptions{Host: host, HTTPHeader: http.Header{"Origin": {origin}}})
	if err != nil {
		t.Fatal(err)
	}
	_, data, err := refused.Read(context.Background())
	if err != nil || !strings.Contains(string(data), `"replaced"`) {
		t.Fatalf("the superseded viewer read %s, %v", data, err)
	}
	if _, _, err := refused.Read(context.Background()); websocket.CloseStatus(err) != 4002 {
		t.Fatalf("the superseded viewer closed with %v", err)
	}
	sendInputs(t, newer, 5)
	awaitInputs(t, f.broker, 5)
	for _, message := range drain(f.broker) {
		if message["type"] == "viewer_gone" || message["type"] == "viewer" {
			t.Fatalf("the refused viewer disturbed the current one: %v", message)
		}
	}
	for _, message := range newer.Seen() {
		if message["type"] == "replaced" {
			t.Fatalf("the current viewer was told %v", message)
		}
	}
	reloaded := watchedAs(t, f, "00112233445566778899aabbccddeeff")
	newer.Await("replaced")
	sendInputs(t, reloaded, 2)
	awaitInputs(t, f.broker, 2)
}

func TestAViewerReturningAfterTheEndIsTurnedAway(t *testing.T) {
	f := start(t)
	f.open(handoffID)
	client := watchedAs(t, f, viewerA)
	f.handle(view.Close{Type: "close", Handoff: handoffID, Outcome: "taken_back"}, nil)
	client.Await("ended")
	var gone *viewtest.StatusError
	if _, err := f.dialAs(handoffID, viewerA, rtctest.Options{}); !errors.As(err, &gone) || gone.Code != http.StatusNotFound {
		t.Fatalf("the viewer returned to an ended handoff: %v", err)
	}
	if recorder := f.request(http.MethodGet, "/h/"+handoffID+"/", nil); recorder.Code != http.StatusNotFound {
		t.Fatalf("the page stayed reachable after the end: %d", recorder.Code)
	}
}

func TestAMalformedViewerIdentityIsRefused(t *testing.T) {
	f := start(t)
	f.open(handoffID)
	for _, viewer := range []string{"short", strings.Repeat("A", 32), strings.Repeat("0", 33)} {
		var refused *viewtest.StatusError
		if _, err := f.dialAs(handoffID, viewer, rtctest.Options{}); !errors.As(err, &refused) || refused.Code != http.StatusBadRequest {
			t.Fatalf("%q: %v", viewer, err)
		}
	}
}

func TestAPingIsAnswered(t *testing.T) {
	f := start(t)
	f.open(handoffID)
	client := f.connect(handoffID, rtctest.Options{})
	client.Signal(map[string]string{"type": "ping"})
	client.Await("pong")
}

func TestAFreshPeerReplacesTheHeldOne(t *testing.T) {
	f := start(t)
	f.open(handoffID)
	client := watchedWebRTC(t, f)
	sendInputs(t, client, 2)
	awaitInputs(t, f.broker, 2)
	old := client.RTC
	if transport := client.Start(false); transport != view.TransportWebRTC {
		t.Fatalf("transport = %s", transport)
	}
	old.Close(t)
	f.broker.Await(t, "viewer_gone")
	f.broker.Await(t, "viewer")
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	if err := rtctest.WaitOpen(ctx, client.RTC.Input); err != nil {
		t.Fatal(err)
	}
	sendInputs(t, client, 4)
	awaitInputs(t, f.broker, 4)
	units := mediatest.Units(1)
	for _, unit := range units {
		f.media(handoffID, unit.Header, unit.Payload)
	}
	client.Await("geometry")
}

func awaitKeyframeRequest(t *testing.T, broker *viewtest.Broker, viewer *rtctest.Viewer) {
	t.Helper()
	deadline := time.After(20 * time.Second)
	for {
		if err := viewer.RequestKeyframe(); err != nil {
			t.Fatal(err)
		}
		retry := time.After(200 * time.Millisecond)
		for waiting := true; waiting; {
			select {
			case message := <-broker.Messages:
				if message["type"] == "keyframe" {
					return
				}
			case <-retry:
				waiting = false
			case <-deadline:
				t.Fatal("the broker got no \"keyframe\" message")
			}
		}
	}
}
