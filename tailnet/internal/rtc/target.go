package rtc

import (
	"sync"
	"time"
)

const (
	appLimitedShare   = 0.5
	appLimitedLoss    = 0.02
	appLimitedBackoff = 0.85
	backoffInterval   = 300 * time.Millisecond
	increaseHeadroom  = 1.5
)

type estimate struct {
	bitrate int
	overuse bool
	loss    float64
}

func estimateOf(bitrate int, stats map[string]any) estimate {
	usage, _ := stats["usage"].(string)
	loss, _ := stats["averageLoss"].(float64)
	return estimate{bitrate: bitrate, overuse: usage == "overuse", loss: loss}
}

type targetGuard struct {
	mu        sync.Mutex
	current   int
	backedOff time.Time
}

func (g *targetGuard) next(e estimate, sent int, now time.Time) int {
	g.mu.Lock()
	defer g.mu.Unlock()
	limited := float64(sent) < appLimitedShare*float64(g.current) && e.loss < appLimitedLoss
	switch {
	case e.bitrate >= g.current:
		g.current = min(e.bitrate, max(g.current, int(increaseHeadroom*float64(sent))))
	case !limited:
		g.current = e.bitrate
	case e.overuse && now.Sub(g.backedOff) >= backoffInterval:
		g.current = max(e.bitrate, int(appLimitedBackoff*float64(g.current)))
		g.backedOff = now
	}
	return g.current
}

func (g *targetGuard) latest() int {
	g.mu.Lock()
	defer g.mu.Unlock()
	return g.current
}
