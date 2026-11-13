package rtc_test

import (
	"bytes"
	"context"
	"fmt"
	"net"
	"net/netip"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/pion/webrtc/v4"

	"betake/tailnet/internal/media"
	"betake/tailnet/internal/media/mediatest"
	"betake/tailnet/internal/rtc"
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

func defaultCaps() rtc.Caps {
	return rtc.Caps{Min: 100_000, Initial: 1_000_000, Max: 4_000_000}
}

type mediaSession struct {
	session   *rtc.Session
	answer    webrtc.SessionDescription
	viewer    *rtctest.Viewer
	keyframes atomic.Int32
	bitrates  chan int
}

func connect(t *testing.T, conn net.PacketConn, options rtctest.Options, caps rtc.Caps) *mediaSession {
	t.Helper()
	engine := rtc.NewEngine(conn, &rtc.Sources{}, rtc.Options{IncludeLoopback: true})
	t.Cleanup(func() { engine.Close() })
	options.Video = true
	m := &mediaSession{viewer: rtctest.New(t, options), bitrates: make(chan int, 1024)}
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	session, answer, err := engine.Answer(ctx, m.viewer.Offer(t, false), []netip.Addr{loopback}, rtc.SessionOptions{
		OnChannel: func(*webrtc.DataChannel) {},
		Media: &rtc.Media{
			Profile:    rtc.ConstrainedBaseline,
			Caps:       caps,
			OnKeyframe: func() { m.keyframes.Add(1) },
			OnBitrate: func(bitrate int) {
				select {
				case m.bitrates <- bitrate:
				default:
				}
			},
		},
	})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { session.Close() })
	m.session, m.answer = session, answer
	if err := m.viewer.Peer.SetRemoteDescription(answer); err != nil {
		t.Fatal(err)
	}
	deadline := time.Now().Add(10 * time.Second)
	for session.Peer.ConnectionState() != webrtc.PeerConnectionStateConnected {
		if time.Now().After(deadline) {
			t.Fatalf("not connected: %v", session.Peer.ConnectionState())
		}
		time.Sleep(10 * time.Millisecond)
	}
	return m
}

func (m *mediaSession) send(t *testing.T, units []mediatest.Unit) []rtc.Written {
	t.Helper()
	var written []rtc.Written
	for _, unit := range units {
		parsed, err := media.ParseUnit(unit.Header, unit.Payload)
		if err != nil {
			t.Fatal(err)
		}
		w, err := m.session.Video.WriteUnit(parsed.TimestampUS, parsed.Profile, unit.Key, unit.Payload)
		if err != nil {
			t.Fatal(err)
		}
		written = append(written, w)
		time.Sleep(5 * time.Millisecond)
	}
	return written
}

func (m *mediaSession) receive(t *testing.T, count int) []rtctest.Sample {
	t.Helper()
	var samples []rtctest.Sample
	timeout := time.After(10 * time.Second)
	for len(samples) < count {
		select {
		case sample := <-m.viewer.Samples:
			samples = append(samples, sample)
		case <-timeout:
			t.Fatalf("received %d of %d samples", len(samples), count)
		}
	}
	return samples
}

func TestAnswerHasOneHostCandidateAndNoServers(t *testing.T) {
	conn := listen(t)
	m := connect(t, conn, rtctest.Options{}, defaultCaps())
	candidates := rtctest.Candidates(m.answer.SDP)
	want := fmt.Sprintf("127.0.0.1 %d typ host", conn.LocalAddr().(*net.UDPAddr).Port)
	if len(candidates) != 1 || !strings.Contains(candidates[0], want) || !strings.Contains(strings.ToLower(candidates[0]), " udp ") {
		t.Fatalf("answer candidates = %q, want one UDP host candidate %q", candidates, want)
	}
	for _, forbidden := range []string{"typ srflx", "typ relay", "stun:", "turn:", ".local"} {
		if strings.Contains(m.answer.SDP, forbidden) {
			t.Fatalf("answer mentions %q:\n%s", forbidden, m.answer.SDP)
		}
	}
	if !strings.Contains(m.answer.SDP, "a=ice-lite") || !strings.Contains(m.answer.SDP, "profile-level-id="+rtc.ConstrainedBaseline) {
		t.Fatalf("answer is not ICE-lite H.264:\n%s", m.answer.SDP)
	}
	if pair, err := m.session.Peer.SCTP().Transport().ICETransport().GetSelectedCandidatePair(); err != nil || pair == nil ||
		pair.Local.Typ != webrtc.ICECandidateTypeHost {
		t.Fatalf("selected pair = %v, %v", pair, err)
	}
}

func TestUnitsArriveUnchanged(t *testing.T) {
	m := connect(t, listen(t), rtctest.Options{}, defaultCaps())
	units := mediatest.Units(1)
	written := m.send(t, units)
	samples := m.receive(t, len(units)-1)
	for i, sample := range samples {
		if want := rtctest.WithoutDelimiters(units[i].Payload); !bytes.Equal(sample.Data, want) {
			t.Fatalf("sample %d differs from unit %d: %d bytes, want %d", i, i, len(sample.Data), len(want))
		}
		if !written[i].Sent || sample.RTPTimestamp != written[i].RTPTimestamp {
			t.Fatalf("sample %d RTP timestamp %d, written %+v", i, sample.RTPTimestamp, written[i])
		}
	}
	if gap := written[1].RTPTimestamp - written[0].RTPTimestamp; gap != 3000 {
		t.Fatalf("RTP timestamps advance by %d per 1/30 s, want 3000", gap)
	}
}

func TestLostPacketsAreRetransmitted(t *testing.T) {
	var dropped atomic.Int32
	var first atomic.Int32
	first.Store(-1)
	m := connect(t, rtctest.Lossy(listen(t), func(sequence uint16) bool {
		first.CompareAndSwap(-1, int32(sequence))
		offset := sequence - uint16(first.Load())
		return offset%5 == 2 && dropped.Add(1) <= 4
	}), rtctest.Options{}, defaultCaps())
	units := mediatest.Units(1)
	m.send(t, units)
	if _, err := m.session.Video.WriteUnit(time.Second.Microseconds(), mediatest.FixtureProfile, units[0].Key, units[0].Payload); err != nil {
		t.Fatal(err)
	}
	samples := m.receive(t, len(units))
	if dropped.Load() == 0 {
		t.Fatal("no packet was dropped")
	}
	for i, sample := range samples {
		if want := rtctest.WithoutDelimiters(units[i].Payload); !bytes.Equal(sample.Data, want) {
			t.Fatalf("sample %d was not repaired", i)
		}
	}
}

func TestPictureLossAsksForAKeyframe(t *testing.T) {
	m := connect(t, listen(t), rtctest.Options{}, defaultCaps())
	m.send(t, mediatest.Units(1)[:2])
	m.receive(t, 1)
	deadline := time.Now().Add(5 * time.Second)
	for m.keyframes.Load() == 0 {
		if time.Now().After(deadline) {
			t.Fatal("PLI did not become a keyframe request")
		}
		if err := m.viewer.RequestKeyframe(); err != nil {
			t.Fatal(err)
		}
		time.Sleep(100 * time.Millisecond)
	}
}

func TestEachSessionHasAFreshCertificate(t *testing.T) {
	first := connect(t, listen(t), rtctest.Options{}, defaultCaps())
	second := connect(t, listen(t), rtctest.Options{}, defaultCaps())
	if first.session.Fingerprint == "" || first.session.Fingerprint == second.session.Fingerprint {
		t.Fatalf("fingerprints %q and %q", first.session.Fingerprint, second.session.Fingerprint)
	}
	if !strings.Contains(first.answer.SDP, strings.ToUpper(first.session.Fingerprint)) &&
		!strings.Contains(first.answer.SDP, first.session.Fingerprint) {
		t.Fatal("the answer does not carry the session certificate's fingerprint")
	}
}

func TestUnitWithAnotherProfileIsRefused(t *testing.T) {
	m := connect(t, listen(t), rtctest.Options{}, defaultCaps())
	if _, err := m.session.Video.WriteUnit(0, "640c1f", true, mediatest.Units(1)[0].Payload); err != rtc.ErrProfileMismatch {
		t.Fatalf("WriteUnit = %v", err)
	}
	if !rtc.SameProfile("42e01f", "42c01f") || rtc.SameProfile("42e01f", "42001f") {
		t.Fatal("Constrained Baseline is matched by constraint_set1")
	}
}
