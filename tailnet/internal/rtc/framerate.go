package rtc

import (
	"time"

	"github.com/pion/rtcp"
)

const (
	framesPerRoundTrip  = 12
	frameRateRiseMargin = 0.75
	roundTripSmoothing  = 4
	lossMemory          = 30 * time.Second
)

var frameRateSteps = [...]int{60, 30, 15}

type frameRateCap struct {
	smoothed time.Duration
	measured bool
	current  int
	lost     time.Time
}

func (c *frameRateCap) loss(now time.Time) {
	c.lost = now
}

func (c *frameRateCap) observe(now time.Time, rtt time.Duration) (int, bool) {
	if c.measured {
		c.smoothed += (rtt - c.smoothed) / roundTripSmoothing
	} else {
		c.smoothed, c.measured = rtt, true
	}
	if c.current == 0 {
		c.current = frameRateSteps[0]
	}
	next := frameRateSteps[0]
	if !c.lost.IsZero() && now.Sub(c.lost) < lossMemory {
		next = c.step()
	}
	if next == c.current {
		return next, false
	}
	c.current = next
	return next, true
}

func (c *frameRateCap) step() int {
	for _, step := range frameRateSteps {
		allowed := float64(framesPerRoundTrip)
		if step > c.current {
			allowed *= frameRateRiseMargin
		}
		if float64(step)*c.smoothed.Seconds() <= allowed {
			return step
		}
	}
	return frameRateSteps[len(frameRateSteps)-1]
}

func reportsLoss(packets []rtcp.Packet) bool {
	for _, packet := range packets {
		switch packet := packet.(type) {
		case *rtcp.TransportLayerNack:
			return true
		case *rtcp.ReceiverReport:
			for _, block := range packet.Reports {
				if block.FractionLost > 0 {
					return true
				}
			}
		}
	}
	return false
}
