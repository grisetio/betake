package serve_test

import (
	"context"
	"crypto/tls"
	"crypto/x509"
	"encoding/binary"
	"encoding/json"
	"errors"
	"io"
	"net"
	"net/http"
	"net/netip"
	"strings"
	"sync"
	"testing"
	"time"

	"tailscale.com/client/tailscale/apitype"
	"tailscale.com/tailcfg"

	"betake/tailnet/internal/access"
	"betake/tailnet/internal/pipe"
	"betake/tailnet/internal/rtc"
	"betake/tailnet/internal/serve"
	"betake/tailnet/internal/view"
	"betake/tailnet/internal/view/viewtest"
)

const (
	gateHost  = "view." + domain
	gateOwner = tailcfg.UserID(7)
	gateNode  = tailcfg.StableNodeID("nViewNode")
)

type fakeWhoIs struct {
	mu      sync.Mutex
	answers map[string]*apitype.WhoIsResponse
	changed chan struct{}
}

func (f *fakeWhoIs) whoIs(ctx context.Context, remote string) (*apitype.WhoIsResponse, error) {
	timeout := time.After(5 * time.Second)
	for {
		f.mu.Lock()
		answer, changed := f.answers[remote], f.changed
		f.mu.Unlock()
		if answer != nil {
			return answer, nil
		}
		select {
		case <-changed:
		case <-ctx.Done():
			return nil, ctx.Err()
		case <-timeout:
			return nil, errors.New("no such peer")
		}
	}
}

func (f *fakeWhoIs) client(pool *x509.CertPool, address string, as *apitype.WhoIsResponse) *http.Client {
	return &http.Client{Transport: &http.Transport{
		DialContext: func(ctx context.Context, network, _ string) (net.Conn, error) {
			conn, err := (&net.Dialer{}).DialContext(ctx, network, address)
			if err != nil {
				return nil, err
			}
			f.allow(conn, as)
			return conn, nil
		},
		TLSClientConfig:   &tls.Config{RootCAs: pool, ServerName: gateHost, MinVersion: tls.VersionTLS12},
		ForceAttemptHTTP2: true,
	}}
}

func (f *fakeWhoIs) allow(conn net.Conn, as *apitype.WhoIsResponse) {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.answers[conn.LocalAddr().String()] = as
	close(f.changed)
	f.changed = make(chan struct{})
}

func http2Settings(t *testing.T, pool *x509.CertPool, address string, whoIs *fakeWhoIs, as *apitype.WhoIsResponse) map[uint16]uint32 {
	t.Helper()
	conn, err := net.Dial("tcp", address)
	if err != nil {
		t.Fatal(err)
	}
	whoIs.allow(conn, as)
	secure := tls.Client(conn, &tls.Config{RootCAs: pool, ServerName: gateHost, MinVersion: tls.VersionTLS12, NextProtos: []string{"h2"}})
	defer secure.Close()
	secure.SetDeadline(time.Now().Add(5 * time.Second))
	if _, err := io.WriteString(secure, "PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n\x00\x00\x00\x04\x00\x00\x00\x00\x00"); err != nil {
		t.Fatal(err)
	}
	if protocol := secure.ConnectionState().NegotiatedProtocol; protocol != "h2" {
		t.Fatalf("negotiated %q, want h2", protocol)
	}
	header := make([]byte, 9)
	if _, err := io.ReadFull(secure, header); err != nil || header[3] != 0x4 {
		t.Fatalf("first frame %x: %v", header, err)
	}
	payload := make([]byte, int(header[0])<<16|int(header[1])<<8|int(header[2]))
	if _, err := io.ReadFull(secure, payload); err != nil {
		t.Fatal(err)
	}
	settings := map[uint16]uint32{}
	for entry := payload; len(entry) >= 6; entry = entry[6:] {
		settings[binary.BigEndian.Uint16(entry)] = binary.BigEndian.Uint32(entry[2:])
	}
	return settings
}

func device(user tailcfg.UserID, id tailcfg.StableNodeID, tags ...string) *apitype.WhoIsResponse {
	return &apitype.WhoIsResponse{
		Node: &tailcfg.Node{
			StableID: id, User: user, Tags: tags,
			Addresses: []netip.Prefix{netip.MustParsePrefix("127.0.0.1/32")},
		},
		UserProfile: &tailcfg.UserProfile{ID: user},
	}
}

func TestTheLinkOpensTheViewOnTheOwnersDevicesOnly(t *testing.T) {
	cert, pool := certificate(t, gateHost)
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	packets, err := net.ListenUDP("udp4", &net.UDPAddr{IP: net.IPv4(127, 0, 0, 1)})
	if err != nil {
		t.Fatal(err)
	}
	engine := rtc.NewEngine(packets, &rtc.Sources{}, rtc.Options{IncludeLoopback: true})
	t.Cleanup(func() { engine.Close() })
	whoIs := &fakeWhoIs{answers: map[string]*apitype.WhoIsResponse{}, changed: make(chan struct{})}
	secure := serve.Gated(listener, func() access.Node { return access.Node{Owner: gateOwner, ID: gateNode} }, whoIs.whoIs,
		func(*tls.ClientHelloInfo) (*tls.Certificate, error) { return cert, nil },
		func(string, ...any) {})
	broker := viewtest.NewBroker()
	views := view.New(view.Config{Host: gateHost, Engine: engine, Broker: broker})
	server := serve.HTTPServer(views)
	go server.Serve(secure)
	t.Cleanup(func() {
		views.Close()
		server.Close()
	})
	handle(t, views, view.Open{
		Type: "open", Handoff: handoffID, Site: "bank.example", Reason: "Sign in",
		Profile: "constrained-baseline", Caps: view.Caps{Min: 100_000, Initial: 1_000_000, Max: 4_000_000}, PathPoints: 128,
	})
	link := broker.Await(t, "opened")["link"].(string)
	if link != "https://"+gateHost+"/h/"+handoffID+"/" {
		t.Fatalf("link = %s", link)
	}
	address := listener.Addr().String()

	for _, refused := range []*apitype.WhoIsResponse{
		device(9, "nTheirs"),
		device(gateOwner, "nServer", "tag:server"),
		device(gateOwner, gateNode),
	} {
		if response, err := whoIs.client(pool, address, refused).Get(link); err == nil {
			response.Body.Close()
			t.Fatalf("%s opened the view: %d", refused.Node.StableID, response.StatusCode)
		}
	}

	phone := whoIs.client(pool, address, device(gateOwner, "nPhone"))
	response, err := phone.Get(link)
	if err != nil {
		t.Fatal(err)
	}
	page, _ := io.ReadAll(response.Body)
	response.Body.Close()
	if response.StatusCode != http.StatusOK || response.Header.Get("Set-Cookie") != "" ||
		response.Header.Get("Content-Type") != "text/html; charset=utf-8" {
		t.Fatalf("page = %d %v", response.StatusCode, response.Header)
	}
	if !strings.Contains(string(page), `src="view.js"`) {
		t.Fatalf("page = %s", page)
	}
	if response.ProtoMajor != 2 {
		t.Fatalf("page came over %s; HTTP/1.1 costs a browser a new connection for each asset it fetches at once", response.Proto)
	}
	const enableConnectProtocol = 0x8
	if settings := http2Settings(t, pool, address, whoIs, device(gateOwner, "nPhone")); settings[enableConnectProtocol] != 0 {
		t.Fatalf("HTTP/2 offers WebSockets over extended CONNECT, which the view's WebSocket cannot accept: %v", settings)
	}
	dial := func(client *http.Client) *viewtest.Client {
		t.Helper()
		connected, err := viewtest.Connect(t, viewtest.Dial{
			URL: "wss://" + gateHost + "/h/" + handoffID + "/ws", Origin: "https://" + gateHost, Client: client,
		})
		if err != nil {
			t.Fatal(err)
		}
		return connected
	}
	earlier := dial(phone)
	if earlier.Handoff["site"] != "bank.example" {
		t.Fatalf("handoff = %v", earlier.Handoff)
	}
	newer := dial(whoIs.client(pool, address, device(gateOwner, "nLaptop")))
	earlier.Await("replaced")
	if status := earlier.Closed(t); status != 4002 {
		t.Fatalf("close status %d", status)
	}
	handle(t, views, view.Close{Type: "close", Handoff: handoffID, Outcome: "taken_back"})
	if ended := newer.Await("ended"); ended["outcome"] != "taken_back" {
		t.Fatalf("ended = %v", ended)
	}
}

func handle(t *testing.T, views *view.Server, message any) {
	t.Helper()
	header, err := json.Marshal(message)
	if err != nil {
		t.Fatal(err)
	}
	if err := views.Handle(pipe.Frame{Header: header}); err != nil {
		t.Fatal(err)
	}
}
