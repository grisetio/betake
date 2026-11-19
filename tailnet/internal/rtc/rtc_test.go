package rtc

import (
	"context"
	"fmt"
	"net"
	"net/netip"
	"strings"
	"testing"
	"testing/synctest"
	"time"

	"github.com/pion/ice/v4"
	"github.com/pion/webrtc/v4"

	"betake/tailnet/internal/rtc/rtctest"
)

var loopback = netip.MustParseAddr("127.0.0.1")

func listen(t *testing.T) *net.UDPConn {
	t.Helper()
	conn, err := net.ListenUDP("udp4", &net.UDPAddr{IP: net.IPv4(127, 0, 0, 1)})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { conn.Close() })
	return conn
}

func TestFilterDropsOtherSourcesAndEverythingOutsideASession(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		network := rtctest.NewNet()
		server, sender := network.Listen(), network.Listen()
		defer server.Close()
		defer sender.Close()
		sources := &Sources{}
		filtered := Filter(server, sources)

		send := func(text string) {
			if _, err := sender.WriteTo([]byte(text), server.LocalAddr()); err != nil {
				t.Fatal(err)
			}
		}
		read := func() (string, error) {
			filtered.SetReadDeadline(time.Now().Add(300 * time.Millisecond))
			buffer := make([]byte, 64)
			n, _, err := filtered.ReadFrom(buffer)
			return string(buffer[:n]), err
		}

		send("outside a session")
		if got, err := read(); err == nil {
			t.Fatalf("read %q with no viewer allowed", got)
		}

		release := sources.Allow(netip.MustParseAddr("127.0.0.2"))
		send("from another source")
		if got, err := read(); err == nil {
			t.Fatalf("read %q from a source that is not the viewer", got)
		}
		release()

		release = sources.Allow(loopback)
		send("from the viewer")
		if got, err := read(); err != nil || got != "from the viewer" {
			t.Fatalf("read %q, %v", got, err)
		}
		release()
		release()

		send("after the session")
		if got, err := read(); err == nil {
			t.Fatalf("read %q after the session ended", got)
		}
		if counts := sources.Counts(); counts != (Counts{Accepted: 1, Dropped: 3}) {
			t.Fatalf("counts = %+v", counts)
		}
	})
}

func viewer(t *testing.T) (*webrtc.PeerConnection, *webrtc.DataChannel) {
	t.Helper()
	var settings webrtc.SettingEngine
	settings.SetIncludeLoopbackCandidate(true)
	settings.SetNetworkTypes([]webrtc.NetworkType{webrtc.NetworkTypeUDP4})
	settings.SetICEMulticastDNSMode(ice.MulticastDNSModeDisabled)
	peer, err := webrtc.NewAPI(webrtc.WithSettingEngine(settings)).NewPeerConnection(webrtc.Configuration{})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { peer.Close() })
	channel, err := peer.CreateDataChannel("probe", nil)
	if err != nil {
		t.Fatal(err)
	}
	return peer, channel
}

func offer(t *testing.T, peer *webrtc.PeerConnection) webrtc.SessionDescription {
	t.Helper()
	description, err := peer.CreateOffer(nil)
	if err != nil {
		t.Fatal(err)
	}
	if err := peer.SetLocalDescription(description); err != nil {
		t.Fatal(err)
	}
	return description
}

func echo(channel *webrtc.DataChannel) {
	channel.OnMessage(func(message webrtc.DataChannelMessage) {
		channel.SendText("echo " + string(message.Data))
	})
}

func candidates(sdp string) []string {
	var lines []string
	for _, line := range strings.Split(sdp, "\n") {
		if strings.HasPrefix(line, "a=candidate:") {
			lines = append(lines, strings.TrimSpace(line))
		}
	}
	return lines
}

func TestAnswerOffersOneHostCandidateAndCarriesData(t *testing.T) {
	server := listen(t)
	engine := NewEngine(server, &Sources{}, Options{IncludeLoopback: true})
	t.Cleanup(func() { engine.Close() })

	client, channel := viewer(t)
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	session, answer, err := engine.Answer(ctx, offer(t, client), []netip.Addr{loopback}, SessionOptions{OnChannel: echo})
	if err != nil {
		t.Fatal(err)
	}
	defer session.Close()

	port := server.LocalAddr().(*net.UDPAddr).Port
	addresses := map[string]bool{}
	for _, line := range candidates(answer.SDP) {
		fields := strings.Fields(line)
		if len(fields) < 8 || !strings.EqualFold(fields[2], "udp") || fields[7] != "host" {
			t.Fatalf("answer candidate = %q, want a UDP host candidate", line)
		}
		addresses[fields[4]+":"+fields[5]] = true
	}
	if want := fmt.Sprintf("127.0.0.1:%d", port); len(addresses) != 1 || !addresses[want] {
		t.Fatalf("answer candidate addresses = %v, want only %s", addresses, want)
	}
	if strings.Contains(answer.SDP, "a=ice-lite") {
		t.Fatal("answer is ICE-lite, so a browser nominates only on its next scheduled check")
	}
	if !strings.Contains(answer.SDP, "a=setup:passive") {
		t.Fatal("answer does not leave the DTLS ClientHello to the browser, which sends it as soon as its own check succeeds")
	}

	replies := make(chan string, 1)
	channel.OnOpen(func() { channel.SendText("ping") })
	channel.OnMessage(func(message webrtc.DataChannelMessage) { replies <- string(message.Data) })
	if err := client.SetRemoteDescription(answer); err != nil {
		t.Fatal(err)
	}
	select {
	case reply := <-replies:
		if reply != "echo ping" {
			t.Fatalf("reply = %q", reply)
		}
	case <-time.After(10 * time.Second):
		t.Fatalf("no reply; connection %v", client.ConnectionState())
	}
}

func TestAnswerDoesNotConnectToAnotherSource(t *testing.T) {
	server := listen(t)
	engine := NewEngine(server, &Sources{}, Options{IncludeLoopback: true})
	t.Cleanup(func() { engine.Close() })

	client, _ := viewer(t)
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	session, answer, err := engine.Answer(ctx, offer(t, client), []netip.Addr{netip.MustParseAddr("127.0.0.2")}, SessionOptions{OnChannel: echo})
	if err != nil {
		t.Fatal(err)
	}
	defer session.Close()
	if err := client.SetRemoteDescription(answer); err != nil {
		t.Fatal(err)
	}
	time.Sleep(3 * time.Second)
	if state := client.ICEConnectionState(); state == webrtc.ICEConnectionStateConnected ||
		state == webrtc.ICEConnectionStateCompleted {
		t.Fatalf("connected from a source that is not the viewer: %v", state)
	}
}

func TestAnswerChecksOnlySourcesThatReachedItAndNotOfferedCandidates(t *testing.T) {
	server := listen(t)
	engine := NewEngine(server, &Sources{}, Options{IncludeLoopback: true})
	t.Cleanup(func() { engine.Close() })
	bait := listen(t)
	port := bait.LocalAddr().(*net.UDPAddr).Port

	client, _ := viewer(t)
	description := offer(t, client)
	candidate := fmt.Sprintf("a=candidate:1 1 udp 2130706431 127.0.0.1 %d typ host\r\n", port)
	description.SDP = strings.Replace(description.SDP, "a=mid:", candidate+"a=mid:", 1)
	if !strings.Contains(description.SDP, candidate) {
		t.Fatal("the offer has no media section to carry a candidate")
	}
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	session, _, err := engine.Answer(ctx, description, []netip.Addr{loopback}, SessionOptions{OnChannel: echo})
	if err != nil {
		t.Fatal(err)
	}
	defer session.Close()
	bait.SetReadDeadline(time.Now().Add(1500 * time.Millisecond))
	if n, from, err := bait.ReadFrom(make([]byte, 1500)); err == nil {
		t.Fatalf("the helper sent %d bytes from %v to a candidate the offer only named", n, from)
	}
}

func TestAnswerRefusesViewerWithoutIPv4(t *testing.T) {
	engine := NewEngine(listen(t), &Sources{}, Options{IncludeLoopback: true})
	t.Cleanup(func() { engine.Close() })
	client, _ := viewer(t)
	_, _, err := engine.Answer(context.Background(), offer(t, client),
		[]netip.Addr{netip.MustParseAddr("fd7a:115c:a1e0::1")}, SessionOptions{OnChannel: echo})
	if err != ErrNoViewerAddress {
		t.Fatalf("Answer = %v, want %v", err, ErrNoViewerAddress)
	}
}
