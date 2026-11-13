package rtc

import (
	"sync"
	"time"

	"github.com/pion/rtcp"
)

const (
	keyframeAnswerWait = time.Second
	keyframeSlack      = 100 * time.Millisecond
	ntpUnixOffset      = 2_208_988_800
)

type keyframeGate struct {
	mu      sync.Mutex
	target  func() int
	asked   time.Time
	pending bool
	settled time.Time
	rtt     time.Duration
}

func (g *keyframeGate) ask(now time.Time) bool {
	g.mu.Lock()
	defer g.mu.Unlock()
	if now.Before(g.settled) || g.pending && now.Sub(g.asked) < keyframeAnswerWait {
		return false
	}
	g.asked, g.pending = now, true
	return true
}

func (g *keyframeGate) sent(now time.Time, bytes int) {
	g.mu.Lock()
	defer g.mu.Unlock()
	g.pending = false
	transit := time.Duration(0)
	if target := g.target(); target > 0 {
		transit = time.Duration(float64(bytes*8) / float64(target) * float64(time.Second))
	}
	g.settled = now.Add(transit + g.rtt + keyframeSlack)
}

func (g *keyframeGate) measure(now time.Time, packets []rtcp.Packet) (time.Duration, bool) {
	var rtt time.Duration
	measured := false
	for _, packet := range packets {
		report, ok := packet.(*rtcp.ReceiverReport)
		if !ok {
			continue
		}
		for _, block := range report.Reports {
			if block.LastSenderReport == 0 {
				continue
			}
			elapsed := ntpMiddle(now) - block.LastSenderReport - block.Delay
			if elapsed >= 1<<31 {
				continue
			}
			rtt, measured = time.Duration(elapsed)*time.Second/(1<<16), true
			g.mu.Lock()
			g.rtt = rtt
			g.mu.Unlock()
		}
	}
	return rtt, measured
}

func ntpMiddle(t time.Time) uint32 {
	nanos := uint64(t.UnixNano())
	seconds := nanos/uint64(time.Second) + ntpUnixOffset
	fraction := (nanos % uint64(time.Second)) << 32 / uint64(time.Second)
	return uint32(seconds<<16 | fraction>>16)
}
