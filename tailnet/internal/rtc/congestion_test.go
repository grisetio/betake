package rtc_test

import (
	"bytes"
	"net"
	"sync/atomic"
	"testing"
	"testing/synctest"
	"time"

	"betake/tailnet/internal/media/mediatest"
	"betake/tailnet/internal/rtc"
	"betake/tailnet/internal/rtc/rtctest"
)

const encoderRate = 30

func padded(unit []byte, size int) []byte {
	if size <= len(unit)+5 {
		return unit
	}
	var out bytes.Buffer
	out.Write(unit)
	out.Write([]byte{0, 0, 0, 1, 6})
	out.Write(bytes.Repeat([]byte{0xaa}, size-len(unit)-5))
	return out.Bytes()
}

type encoder struct {
	target atomic.Int64
	stop   chan struct{}
	done   chan struct{}
}

func encode(t *testing.T, m *mediaSession, initial int) *encoder {
	e := &encoder{stop: make(chan struct{}), done: make(chan struct{})}
	e.target.Store(int64(initial))
	units := mediatest.Units(1)
	go func() {
		defer close(e.done)
		ticker := time.NewTicker(time.Second / encoderRate)
		defer ticker.Stop()
		start := time.Now()
		for i := 0; ; i++ {
			select {
			case <-e.stop:
				return
			case bitrate := <-m.bitrates:
				e.target.Store(int64(bitrate))
				continue
			case <-ticker.C:
				now := time.Now()
				unit := units[1+i%(mediatest.FixtureKeyGap-1)].Payload
				if i == 0 {
					unit = units[0].Payload
				}
				size := int(e.target.Load()) / encoderRate / 8
				if _, err := m.session.Video.WriteUnit(now.Sub(start).Microseconds(), mediatest.FixtureProfile, i == 0, padded(unit, size)); err != nil {
					t.Error(err)
					return
				}
			}
		}
	}()
	t.Cleanup(func() {
		close(e.stop)
		<-e.done
	})
	return e
}

func connectInMemory(t *testing.T, wrap func(net.PacketConn) net.PacketConn, caps rtc.Caps) *mediaSession {
	t.Helper()
	network := rtctest.NewNet()
	server, viewer := network.Listen(), network.Listen()
	t.Cleanup(func() {
		server.Close()
		viewer.Close()
	})
	return connect(t, wrap(server), rtctest.Options{Conn: viewer}, caps)
}

func (e *encoder) settle(t *testing.T, within time.Duration, done func(int) bool) int {
	t.Helper()
	deadline := time.Now().Add(within)
	for time.Now().Before(deadline) {
		if target := int(e.target.Load()); done(target) {
			return target
		}
		time.Sleep(100 * time.Millisecond)
	}
	t.Fatalf("the encoder's bitrate stayed at %d bit/s", e.target.Load())
	return 0
}

func TestEncoderBitrateFollowsTheCongestionEstimate(t *testing.T) {
	if testing.Short() {
		t.Skip("runs an emulated link for tens of seconds")
	}
	synctest.Test(t, func(t *testing.T) {
		caps := rtc.Caps{Min: 150_000, Initial: 2_500_000, Max: 6_000_000}
		link := rtctest.NewLink(700_000, 40*time.Millisecond, 150*time.Millisecond)
		var lossy atomic.Bool
		lossy.Store(true)
		m := connectInMemory(t, func(conn net.PacketConn) net.PacketConn {
			return rtctest.Lossy(rtctest.Shaped(conn, link), func(sequence uint16) bool {
				return lossy.Load() && sequence%50 == 0
			})
		}, caps)
		e := encode(t, m, caps.Initial)

		low := e.settle(t, 30*time.Second, func(target int) bool { return target <= 1_000_000 })
		t.Logf("on a 700 kbit/s link with 2%% loss the encoder fell to %d bit/s; %d datagrams dropped at the queue", low, link.Dropped())

		lossy.Store(false)
		link.SetRate(20_000_000)
		high := e.settle(t, 60*time.Second, func(target int) bool { return 2*target >= 3*low })
		t.Logf("after the link widened to 20 Mbit/s without loss the encoder rose to %d bit/s", high)

		if got := caps.Clamp(high); got != high {
			t.Fatalf("bitrate %d is outside the caps %+v", high, caps)
		}
	})
}

func TestCapsClamp(t *testing.T) {
	caps := rtc.Caps{Min: 100, Initial: 200, Max: 300}
	for in, want := range map[int]int{50: 100, 250: 250, 900: 300} {
		if got := caps.Clamp(in); got != want {
			t.Fatalf("Clamp(%d) = %d, want %d", in, got, want)
		}
	}
	if (rtc.Caps{Min: 0, Initial: 1, Max: 2}).Valid() || !caps.Valid() {
		t.Fatal("Valid")
	}
}

type phase struct {
	until time.Duration
	every int
	size  func(frame int) int
}

func play(t *testing.T, m *mediaSession, phases []phase) {
	t.Helper()
	units := mediatest.Units(1)
	ticker := time.NewTicker(time.Second / 60)
	defer ticker.Stop()
	start := time.Now()
	current := 0
	for i := 0; ; i++ {
		<-ticker.C
		now := time.Now()
		for current < len(phases) && now.Sub(start) >= phases[current].until {
			current++
		}
		if current == len(phases) {
			return
		}
		if i%phases[current].every != 0 {
			continue
		}
		unit := units[1+i%(mediatest.FixtureKeyGap-1)].Payload
		if i == 0 {
			unit = units[0].Payload
		}
		if _, err := m.session.Video.WriteUnit(now.Sub(start).Microseconds(), mediatest.FixtureProfile, i == 0, padded(unit, phases[current].size(i))); err != nil {
			t.Fatal(err)
		}
	}
}

func lowestAfter(m *mediaSession, from time.Duration, initial int) func() int {
	var lowest atomic.Int64
	lowest.Store(int64(initial))
	start := time.Now()
	done := make(chan struct{})
	stopped := make(chan struct{})
	go func() {
		defer close(stopped)
		for {
			select {
			case <-done:
				return
			case bitrate := <-m.bitrates:
				if time.Since(start) >= from && int64(bitrate) < lowest.Load() {
					lowest.Store(int64(bitrate))
				}
			}
		}
	}()
	return func() int {
		close(done)
		<-stopped
		return int(lowest.Load())
	}
}

func TestTargetHoldsWhenAnIdleStreamStartsMovingOnAFastLink(t *testing.T) {
	if testing.Short() {
		t.Skip("runs an emulated link for several seconds")
	}
	synctest.Test(t, func(t *testing.T) {
		caps := rtc.Caps{Min: 150_000, Initial: 8_000_000, Max: 8_000_000}
		link := rtctest.NewLink(50_000_000, 2*time.Millisecond, 100*time.Millisecond)
		m := connectInMemory(t, func(conn net.PacketConn) net.PacketConn { return rtctest.Shaped(conn, link) }, caps)
		idle := phase{until: 3 * time.Second, every: 1, size: func(int) int { return 450 }}
		moving := phase{until: 13 * time.Second, every: 2, size: func(frame int) int {
			if frame%60 == 0 {
				return 120_000
			}
			return 12_000 + frame*7919%28_000
		}}
		lowest := lowestAfter(m, idle.until, caps.Max)
		play(t, m, []phase{idle, moving})
		low := lowest()
		t.Logf("while moving on a 50 Mbit/s link the target fell to %d bit/s; %d datagrams dropped at the queue", low, link.Dropped())
		if 2*low < caps.Max {
			t.Fatalf("the target fell to %d bit/s on a link with room for %d", low, 50_000_000)
		}
	})
}

func highestUntil(m *mediaSession, until time.Duration, initial int) func() int {
	var highest atomic.Int64
	highest.Store(int64(initial))
	start := time.Now()
	done := make(chan struct{})
	stopped := make(chan struct{})
	go func() {
		defer close(stopped)
		for {
			select {
			case <-done:
				return
			case bitrate := <-m.bitrates:
				if time.Since(start) < until && int64(bitrate) > highest.Load() {
					highest.Store(int64(bitrate))
				}
			}
		}
	}()
	return func() int {
		close(done)
		<-stopped
		return int(highest.Load())
	}
}

func TestIdleStreamKeepsItsTargetWithinReachOfWhatItSends(t *testing.T) {
	if testing.Short() {
		t.Skip("runs an emulated link for several seconds")
	}
	synctest.Test(t, func(t *testing.T) {
		caps := rtc.Caps{Min: 150_000, Initial: 2_500_000, Max: 8_000_000}
		link := rtctest.NewLink(6_000_000, 35*time.Millisecond, 200*time.Millisecond)
		m := connectInMemory(t, func(conn net.PacketConn) net.PacketConn { return rtctest.Shaped(conn, link) }, caps)
		idle := phase{until: 10 * time.Second, every: 1, size: func(int) int { return 450 }}
		highest := highestUntil(m, idle.until, caps.Initial)
		play(t, m, []phase{idle})
		high := highest()
		t.Logf("while idle on a 6 Mbit/s link the target rose to %d bit/s", high)
		if high > caps.Initial {
			t.Fatalf("an idle stream sending about %d bit/s had its target raised to %d", 450*60*8, high)
		}
	})
}
