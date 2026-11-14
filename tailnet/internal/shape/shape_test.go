package shape_test

import (
	"math"
	"net"
	"testing"
	"time"

	"betake/tailnet/internal/shape"
)

func ms(d time.Duration) float64 { return float64(d) / float64(time.Millisecond) }

func TestTheRateLimitHoldsThroughputAtTheConfiguredRate(t *testing.T) {
	link := shape.Link{RateKbps: 400, QueueMS: 1e9}
	schedule := shape.NewSchedule(link, 1)
	const size = 1000
	var last time.Duration
	for i := range 1000 {
		arrive, verdict := schedule.Admit(0, size)
		if verdict != shape.Delivered {
			t.Fatalf("packet %d: %v", i, verdict)
		}
		last = arrive
	}
	kbps := float64(1000*size*8) / last.Seconds() / 1000
	if math.Abs(kbps-400) > 400*0.01 {
		t.Fatalf("throughput %.1f kbit/s, want 400", kbps)
	}
}

func TestTheBucketLetsOneBurstThroughWithoutDelay(t *testing.T) {
	schedule := shape.NewSchedule(shape.Link{RateKbps: 8, QueueMS: 1e9, BurstB: 3000}, 1)
	for range 3 {
		if arrive, _ := schedule.Admit(0, 1000); arrive != 0 {
			t.Fatalf("a packet inside the burst waited %v", arrive)
		}
	}
	if arrive, _ := schedule.Admit(0, 1000); ms(arrive) != 1000 {
		t.Fatalf("the packet after the burst left at %v, want 1s at 1000 B/s", arrive)
	}
}

func TestTheQueueDropsTailPacketsBeyondItsBoundInMilliseconds(t *testing.T) {
	link := shape.Link{RateKbps: 80, QueueMS: 200}
	schedule := shape.NewSchedule(link, 1)
	var delivered, dropped int
	var worst time.Duration
	for i := range 400 {
		at := time.Duration(i) * 5 * time.Millisecond
		arrive, verdict := schedule.Admit(at, 1000)
		switch verdict {
		case shape.Delivered:
			delivered++
			worst = max(worst, arrive-at)
		case shape.DroppedAtQueue:
			dropped++
		}
	}
	if ms(worst) > 200+100 {
		t.Fatalf("a delivered packet queued %v, beyond the 200 ms bound plus one packet time", worst)
	}
	if dropped == 0 || delivered == 0 {
		t.Fatalf("delivered %d dropped %d; an offered load of 1600 kbit/s through 80 kbit/s should drop", delivered, dropped)
	}
	sent := time.Duration(400) * 5 * time.Millisecond
	kbps := float64(delivered*1000*8) / sent.Seconds() / 1000
	if kbps > 80*1.15 {
		t.Fatalf("delivered %.1f kbit/s through an 80 kbit/s link", kbps)
	}
}

func TestRandomLossMatchesTheConfiguredRate(t *testing.T) {
	schedule := shape.NewSchedule(shape.Link{RateKbps: 1e9, QueueMS: 1e9, Loss: 0.05}, 7)
	lost := 0
	const n = 200_000
	for i := range n {
		if _, verdict := schedule.Admit(time.Duration(i)*time.Millisecond, 100); verdict == shape.LostAtRandom {
			lost++
		}
	}
	if rate := float64(lost) / n; math.Abs(rate-0.05) > 0.003 {
		t.Fatalf("loss %.4f, want 0.05", rate)
	}
}

func TestDelayAndJitterStayInBoundsAndKeepOrder(t *testing.T) {
	schedule := shape.NewSchedule(shape.Link{RateKbps: 1e9, QueueMS: 1e9, DelayMS: 35, JitterMS: 10}, 3)
	var previous, sum time.Duration
	const n = 20_000
	for i := range n {
		at := time.Duration(i) * 20 * time.Millisecond
		arrive, _ := schedule.Admit(at, 100)
		if arrive < previous {
			t.Fatalf("packet %d overtook the one before it", i)
		}
		previous = arrive
		delay := arrive - at
		if ms(delay) < 25-0.01 || ms(delay) > 45+0.01 {
			t.Fatalf("packet %d delayed %v outside 35±10 ms", i, delay)
		}
		sum += delay
	}
	if mean := ms(sum) / n; math.Abs(mean-35) > 0.5 {
		t.Fatalf("mean delay %.2f ms, want 35", mean)
	}
}

func TestTheSameSeedGivesTheSameSchedule(t *testing.T) {
	link := shape.Link{RateKbps: 150, QueueMS: 500, DelayMS: 200, JitterMS: 60, Loss: 0.05}
	a, b := shape.NewSchedule(link, 9), shape.NewSchedule(link, 9)
	for i := range 5000 {
		at := time.Duration(i) * 3 * time.Millisecond
		x, vx := a.Admit(at, 1200)
		y, vy := b.Admit(at, 1200)
		if x != y || vx != vy {
			t.Fatalf("packet %d differs between equal seeds", i)
		}
	}
}

func TestAWrappedSocketDelaysBothDirections(t *testing.T) {
	raw, err := net.ListenUDP("udp4", &net.UDPAddr{IP: net.IPv4(127, 0, 0, 1)})
	if err != nil {
		t.Fatal(err)
	}
	link := shape.Link{RateKbps: 10_000, QueueMS: 100, DelayMS: 30}
	shaped, err := shape.Wrap(raw, shape.Profile{Down: link, Up: link})
	if err != nil {
		t.Fatal(err)
	}
	defer shaped.Close()
	peer, err := net.ListenUDP("udp4", &net.UDPAddr{IP: net.IPv4(127, 0, 0, 1)})
	if err != nil {
		t.Fatal(err)
	}
	defer peer.Close()
	go func() {
		buffer := make([]byte, 1500)
		for {
			n, addr, err := shaped.ReadFrom(buffer)
			if err != nil {
				return
			}
			shaped.WriteTo(buffer[:n], addr)
		}
	}()
	buffer := make([]byte, 1500)
	peer.SetReadDeadline(time.Now().Add(5 * time.Second))
	for range 5 {
		sent := time.Now()
		if _, err := peer.WriteTo([]byte("ping"), shaped.LocalAddr()); err != nil {
			t.Fatal(err)
		}
		if _, _, err := peer.ReadFrom(buffer); err != nil {
			t.Fatal(err)
		}
		if rtt := time.Since(sent); ms(rtt) < 60 || ms(rtt) > 120 {
			t.Fatalf("round trip %v, want about 60 ms", rtt)
		}
	}
	down, up := shaped.Counts()
	if down.Delivered != 5 || up.Delivered != 5 {
		t.Fatalf("counted down %+v up %+v", down, up)
	}
}

func TestABlackoutDropsBothWaysAndThenRestores(t *testing.T) {
	raw, err := net.ListenUDP("udp4", &net.UDPAddr{IP: net.IPv4(127, 0, 0, 1)})
	if err != nil {
		t.Fatal(err)
	}
	link := shape.Link{RateKbps: 10_000, QueueMS: 100}
	shaped, err := shape.Wrap(raw, shape.Profile{Down: link, Up: link})
	if err != nil {
		t.Fatal(err)
	}
	defer shaped.Close()
	peer, err := net.ListenUDP("udp4", &net.UDPAddr{IP: net.IPv4(127, 0, 0, 1)})
	if err != nil {
		t.Fatal(err)
	}
	defer peer.Close()
	go func() {
		buffer := make([]byte, 1500)
		for {
			n, addr, err := shaped.ReadFrom(buffer)
			if err != nil {
				return
			}
			shaped.WriteTo(buffer[:n], addr)
		}
	}()
	roundTrip := func() bool {
		peer.WriteTo([]byte("ping"), shaped.LocalAddr())
		peer.SetReadDeadline(time.Now().Add(150 * time.Millisecond))
		_, _, err := peer.ReadFrom(make([]byte, 64))
		return err == nil
	}
	if !roundTrip() {
		t.Fatal("no echo before the blackout")
	}
	shaped.Blackout(400 * time.Millisecond)
	if roundTrip() {
		t.Fatal("an echo crossed the blackout")
	}
	time.Sleep(400 * time.Millisecond)
	if !roundTrip() {
		t.Fatal("no echo after the blackout")
	}
	if banned, ok := shaped.BanLatest(); !ok || banned.Port() != uint16(peer.LocalAddr().(*net.UDPAddr).Port) {
		t.Fatalf("banned %v, want the peer's port", banned)
	}
	if roundTrip() {
		t.Fatal("an echo reached a banned 5-tuple")
	}
	other, err := net.ListenUDP("udp4", &net.UDPAddr{IP: net.IPv4(127, 0, 0, 1)})
	if err != nil {
		t.Fatal(err)
	}
	defer other.Close()
	other.WriteTo([]byte("ping"), shaped.LocalAddr())
	other.SetReadDeadline(time.Now().Add(150 * time.Millisecond))
	if _, _, err := other.ReadFrom(make([]byte, 64)); err != nil {
		t.Fatal("a fresh 5-tuple did not get through after the ban")
	}
	down, up := shaped.Counts()
	if down.Blackholed+up.Blackholed == 0 {
		t.Fatal("blackholed packets were not counted")
	}
}

func TestTheTraceSeesEachDatagramWithItsArrivalAndVerdict(t *testing.T) {
	raw, err := net.ListenUDP("udp4", &net.UDPAddr{IP: net.IPv4(127, 0, 0, 1)})
	if err != nil {
		t.Fatal(err)
	}
	link := shape.Link{RateKbps: 10_000, QueueMS: 100, DelayMS: 20}
	shaped, err := shape.Wrap(raw, shape.Profile{Down: link, Up: link})
	if err != nil {
		t.Fatal(err)
	}
	defer shaped.Close()
	seen := make(chan shape.Datagram, 4)
	shaped.Trace(func(d shape.Datagram) {
		d.Data = append([]byte(nil), d.Data...)
		seen <- d
	})
	peer, err := net.ListenUDP("udp4", &net.UDPAddr{IP: net.IPv4(127, 0, 0, 1)})
	if err != nil {
		t.Fatal(err)
	}
	defer peer.Close()
	peer.WriteTo([]byte("up"), shaped.LocalAddr())
	buffer := make([]byte, 64)
	n, addr, err := shaped.ReadFrom(buffer)
	if err != nil || string(buffer[:n]) != "up" {
		t.Fatalf("read %q %v", buffer[:n], err)
	}
	shaped.WriteTo([]byte("down"), addr)
	for _, want := range []struct {
		data    string
		inbound bool
	}{{"up", true}, {"down", false}} {
		d := <-seen
		if string(d.Data) != want.data || d.Inbound != want.inbound || d.Verdict != shape.Delivered {
			t.Fatalf("traced %q inbound %v verdict %v, want %q inbound %v delivered", d.Data, d.Inbound, d.Verdict, want.data, want.inbound)
		}
		if delay := d.Arrive.Sub(d.At); ms(delay) < 19 || ms(delay) > 40 {
			t.Fatalf("%q arrives %v after it was admitted, want about 20 ms", d.Data, delay)
		}
	}
}
