package serve_test

import (
	"bytes"
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"crypto/x509/pkix"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log"
	"math/big"
	"net"
	"net/http"
	"net/http/httptest"
	"net/netip"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"tailscale.com/derp/derpserver"
	"tailscale.com/ipn/store/mem"
	"tailscale.com/net/netns"
	"tailscale.com/net/stun/stuntest"
	"tailscale.com/tailcfg"
	"tailscale.com/tsnet"
	"tailscale.com/tstest/integration/testcontrol"
	"tailscale.com/types/key"
	"tailscale.com/types/logger"
	"tailscale.com/types/nettype"

	"live-web/tailnet/internal/claim/claimtest"
	"live-web/tailnet/internal/media"
	"live-web/tailnet/internal/media/mediatest"
	"live-web/tailnet/internal/pipe"
	"live-web/tailnet/internal/rtc"
	"live-web/tailnet/internal/rtc/rtctest"
	"live-web/tailnet/internal/serve"
	"live-web/tailnet/internal/view"
	"live-web/tailnet/internal/view/viewtest"
)

const (
	domain     = "tail-test.ts.net"
	handoffID  = "h_tailnet"
	helperPort = 41700
	viewerPort = 41701
	otherPort  = 41702
)

func startControl(t *testing.T) string {
	t.Helper()
	netns.SetEnabled(false)
	t.Cleanup(func() { netns.SetEnabled(true) })
	control := &testcontrol.Server{
		DERPMap:          relays(t),
		DNSConfig:        &tailcfg.DNSConfig{Proxied: true},
		MagicDNSDomain:   domain,
		AllNodesSameUser: true,
		Logf:             logger.Discard,
	}
	control.HTTPTestServer = httptest.NewUnstartedServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if !controlPath(r.URL.Path) {
			http.NotFound(w, r)
			return
		}
		control.ServeHTTP(w, r)
	}))
	control.HTTPTestServer.Start()
	t.Cleanup(control.HTTPTestServer.Close)
	return control.HTTPTestServer.URL
}

func relays(t *testing.T) *tailcfg.DERPMap {
	t.Helper()
	relay := derpserver.New(key.NewNode(), logger.Discard)
	t.Cleanup(func() { relay.Close() })
	server := httptest.NewUnstartedServer(derpserver.Handler(relay))
	server.Config.TLSNextProto = map[string]func(*http.Server, *tls.Conn, http.Handler){}
	server.Config.ErrorLog = log.New(io.Discard, "", 0)
	server.StartTLS()
	t.Cleanup(server.Close)
	stun, stopSTUN := stuntest.ServeWithPacketListener(t, nettype.Std{})
	t.Cleanup(stopSTUN)
	return &tailcfg.DERPMap{Regions: map[int]*tailcfg.DERPRegion{1: {
		RegionID: 1, RegionCode: "test",
		Nodes: []*tailcfg.DERPNode{{
			Name: "t1", RegionID: 1, HostName: "127.0.0.1", IPv4: "127.0.0.1", IPv6: "none",
			STUNPort: stun.Port, DERPPort: server.Listener.Addr().(*net.TCPAddr).Port,
			InsecureForTests: true, STUNTestIP: "127.0.0.1",
		}},
	}}}
}

func controlPath(path string) bool {
	switch {
	case path == "/key", path == "/ts2021", path == "/generate_204":
		return true
	case strings.HasPrefix(path, "/machine/"), strings.HasPrefix(path, "/c2n/"):
		return true
	}
	return false
}

type node struct {
	server *tsnet.Server
	ip4    netip.Addr
	id     tailcfg.StableNodeID
	host   string
}

func startNode(t *testing.T, ctx context.Context, control, hostname string) node {
	t.Helper()
	server := &tsnet.Server{
		Dir:        filepath.Join(t.TempDir(), hostname),
		ControlURL: control,
		Hostname:   hostname,
		Store:      new(mem.Store),
		Ephemeral:  true,
		Logf:       logger.Discard,
		UserLogf:   logger.Discard,
	}
	t.Cleanup(func() { server.Close() })
	status, err := server.Up(ctx)
	if err != nil {
		t.Fatal(err)
	}
	ip4, _ := server.TailscaleIPs()
	return node{server: server, ip4: ip4, id: status.Self.ID, host: strings.TrimSuffix(status.Self.DNSName, ".")}
}

func certificate(t *testing.T, host string) (*tls.Certificate, *x509.CertPool) {
	t.Helper()
	key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	template := &x509.Certificate{
		SerialNumber: big.NewInt(1),
		Subject:      pkix.Name{CommonName: host},
		DNSNames:     []string{host},
		NotBefore:    time.Now().Add(-time.Hour),
		NotAfter:     time.Now().Add(time.Hour),
		KeyUsage:     x509.KeyUsageDigitalSignature,
		ExtKeyUsage:  []x509.ExtKeyUsage{x509.ExtKeyUsageServerAuth},
	}
	der, err := x509.CreateCertificate(rand.Reader, template, template, &key.PublicKey, key)
	if err != nil {
		t.Fatal(err)
	}
	parsed, err := x509.ParseCertificate(der)
	if err != nil {
		t.Fatal(err)
	}
	pool := x509.NewCertPool()
	pool.AddCert(parsed)
	return &tls.Certificate{Certificate: [][]byte{der}, PrivateKey: key, Leaf: parsed}, pool
}

type broker struct {
	conn   *pipe.Conn
	frames chan pipe.Frame
}

func (b *broker) await(t *testing.T, kind string) map[string]any {
	t.Helper()
	timeout := time.After(30 * time.Second)
	for {
		select {
		case frame := <-b.frames:
			if frame.Type() != kind {
				continue
			}
			var message map[string]any
			if err := json.Unmarshal(frame.Header, &message); err != nil {
				t.Fatal(err)
			}
			return message
		case <-timeout:
			t.Fatalf("the broker got no %q message", kind)
		}
	}
}

func (b *broker) send(t *testing.T, message any) {
	t.Helper()
	if err := b.conn.Send(message); err != nil {
		t.Fatal(err)
	}
}

func (b *broker) media(t *testing.T, header json.RawMessage, payload []byte) {
	t.Helper()
	if err := b.conn.SendBinary(view.Media{Type: "media", Handoff: handoffID, Media: header}, payload); err != nil {
		t.Fatal(err)
	}
}

func viewerClient(from node, helper node, pool *x509.CertPool) *http.Client {
	return &http.Client{Transport: &http.Transport{
		DialContext: func(ctx context.Context, _, _ string) (net.Conn, error) {
			return from.server.Dial(ctx, "tcp", netip.AddrPortFrom(helper.ip4, 443).String())
		},
		TLSClientConfig: &tls.Config{RootCAs: pool, ServerName: helper.host, MinVersion: tls.VersionTLS12},
	}}
}

func connect(t *testing.T, from, helper node, pool *x509.CertPool, options rtctest.Options) (*viewtest.Client, error) {
	t.Helper()
	deadline := time.Now().Add(45 * time.Second)
	for {
		client, err := viewtest.Connect(t, viewtest.Dial{
			URL:     "wss://" + helper.host + "/h/" + handoffID + "/ws",
			Origin:  "https://" + helper.host,
			Client:  viewerClient(from, helper, pool),
			Options: options,
		})
		var status *viewtest.StatusError
		if err == nil || errors.As(err, &status) || time.Now().After(deadline) {
			return client, err
		}
		time.Sleep(250 * time.Millisecond)
	}
}

func TestViewerOnAnotherNodeWatchesAndTypesThroughTheHelper(t *testing.T) {
	if testing.Short() {
		t.Skip("starts three tsnet nodes")
	}
	ctx, cancel := context.WithTimeout(context.Background(), 2*time.Minute)
	defer cancel()
	control := startControl(t)
	helper := startNode(t, ctx, control, "view")
	viewer := startNode(t, ctx, control, "phone")
	other := startNode(t, ctx, control, "laptop")
	if !strings.HasSuffix(helper.host, "."+domain) {
		t.Fatalf("helper host %q", helper.host)
	}
	cert, pool := certificate(t, helper.host)
	claims := claimtest.New()
	sources := &rtc.Sources{}
	helperEnd, brokerEnd := net.Pipe()
	b := &broker{conn: pipe.New(brokerEnd), frames: make(chan pipe.Frame, 4096)}
	go func() {
		for {
			frame, err := b.conn.Read()
			if err != nil {
				return
			}
			b.frames <- frame
		}
	}()
	served := make(chan error, 1)
	go func() {
		served <- serve.Run(ctx, serve.Config{
			Node:        helper.server,
			Pipe:        helperEnd,
			Claims:      claims,
			Certificate: func(*tls.ClientHelloInfo) (*tls.Certificate, error) { return cert, nil },
			UDPPort:     helperPort,
			Sources:     sources,
		})
	}()
	if ready := b.await(t, "ready"); ready["host"] != helper.host {
		t.Fatalf("ready = %v", ready)
	}
	b.send(t, view.Open{
		Type: "open", Handoff: handoffID, Site: "bank.example", Reason: "Sign in",
		Profile: "constrained-baseline", Caps: view.Caps{Min: 100_000, Initial: 1_000_000, Max: 4_000_000},
	})
	if opened := b.await(t, "opened"); opened["link"] != "https://"+helper.host+"/h/"+handoffID+"/" {
		t.Fatalf("opened = %v", opened)
	}
	claims.Grant(handoffID, viewer.id, viewer.ip4)

	var refused *viewtest.StatusError
	if _, err := connect(t, other, helper, pool, rtctest.Options{}); !errors.As(err, &refused) || refused.Code != http.StatusForbidden {
		t.Fatalf("an unclaimed node reached the view: %v", err)
	}

	packets, err := viewer.server.ListenPacket("udp4", netip.AddrPortFrom(viewer.ip4, viewerPort).String())
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { packets.Close() })
	client, err := connect(t, viewer, helper, pool, rtctest.Options{Conn: packets})
	if err != nil {
		t.Fatal(err)
	}
	if transport := client.Start(false); transport != view.TransportWebRTC {
		t.Fatalf("transport = %s, fallback %q", transport, client.Fallback)
	}
	b.await(t, "viewer")
	waitCtx, waitCancel := context.WithTimeout(ctx, 20*time.Second)
	defer waitCancel()
	if err := rtctest.WaitOpen(waitCtx, client.RTC.Input, client.RTC.Control, client.RTC.StillChan); err != nil {
		t.Fatal(err)
	}

	stray, err := other.server.ListenPacket("udp4", netip.AddrPortFrom(other.ip4, otherPort).String())
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { stray.Close() })
	before := sources.Counts()
	target := net.UDPAddrFromAddrPort(netip.AddrPortFrom(helper.ip4, helperPort))
	for range 20 {
		stray.WriteTo([]byte("not from the viewer"), target)
	}

	for seq := range 30 {
		if err := client.Send(fmt.Sprintf(`{"type":"key","action":"press","key":"a","seq":%d}`, seq)); err != nil {
			t.Fatal(err)
		}
	}
	for want := range 30 {
		input := b.await(t, "input")
		var message struct{ Seq int }
		json.Unmarshal([]byte(input["message"].(string)), &message)
		if message.Seq != want {
			t.Fatalf("input %d arrived as %v", want, input)
		}
	}

	units := mediatest.Units(1)
	for _, unit := range units {
		b.media(t, unit.Header, unit.Payload)
	}
	rtpOf := map[int]uint32{}
	deadline := time.After(20 * time.Second)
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
	header, png := mediatest.Still(1, 4, media.Rect{X: 2, Y: 4, Width: 64, Height: 48}, 3)
	b.media(t, header, png)
	select {
	case still := <-client.RTC.Stills:
		if !bytes.Equal(still.PNG, png) || still.Header.RTP != rtpOf[4] {
			t.Fatalf("still %+v, rtp of composite 4 = %d", still.Header, rtpOf[4])
		}
	case <-time.After(20 * time.Second):
		t.Fatal("no still")
	}

	stray.WriteTo([]byte("not from the viewer"), target)
	for sources.Counts().Since(before).Dropped < 20 {
		select {
		case <-time.After(20 * time.Millisecond):
		case <-ctx.Done():
			t.Fatalf("dropped %d stray datagrams", sources.Counts().Since(before).Dropped)
		}
	}
	if accepted := sources.Counts().Since(before).Accepted; accepted == 0 {
		t.Fatal("no datagram from the viewer was accepted")
	}

	b.send(t, view.Close{Type: "close", Handoff: handoffID, Outcome: "done"})
	if ended := client.Await("ended"); ended["outcome"] != "done" {
		t.Fatalf("ended = %v", ended)
	}
	brokerEnd.Close()
	select {
	case err := <-served:
		if err != nil {
			t.Fatalf("serve: %v", err)
		}
	case <-time.After(10 * time.Second):
		t.Fatal("the helper kept running after the broker went away")
	}
}
