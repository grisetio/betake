package rtc

import (
	"testing"
	"time"
)

func steadily(bitrate int) sent { return sent{recent: bitrate, sustained: bitrate} }

func TestGuardFollowsARisingEstimateTheSenderCanUse(t *testing.T) {
	g := &targetGuard{current: 2_500_000}
	if got := g.next(estimate{bitrate: 3_000_000}, steadily(2_500_000), time.Unix(0, 0)); got != 3_000_000 {
		t.Fatalf("target %d after the estimate rose to 3 Mbit/s while sending 2.5 Mbit/s", got)
	}
}

func TestGuardRaisesTheTargetNoFurtherThanItsHeadroomOverWhatTheSenderSends(t *testing.T) {
	g := &targetGuard{current: 2_500_000}
	if got := g.next(estimate{bitrate: 8_000_000}, steadily(3_000_000), time.Unix(0, 0)); got != int(increaseHeadroom*3_000_000) {
		t.Fatalf("target %d after the estimate rose to 8 Mbit/s while sending 3 Mbit/s", got)
	}
}

func TestGuardHoldsTheTargetWhenAnIdleSenderSeesTheEstimateRise(t *testing.T) {
	g := &targetGuard{current: 2_500_000}
	if got := g.next(estimate{bitrate: 8_000_000}, steadily(200_000), time.Unix(0, 0)); got != 2_500_000 {
		t.Fatalf("target %d after the estimate rose to 8 Mbit/s while sending 200 kbit/s", got)
	}
}

func TestGuardFollowsADecreaseWhileTheSenderKeepsFillingItsTarget(t *testing.T) {
	g := &targetGuard{current: 4_000_000}
	if got := g.next(estimate{bitrate: 1_000_000, overuse: true}, steadily(3_000_000), time.Unix(0, 0)); got != 1_000_000 {
		t.Fatalf("target %d after an overuse while sending 3 of 4 Mbit/s", got)
	}
}

func TestGuardHoldsAFilledTargetThroughADecreaseWithoutOveruse(t *testing.T) {
	g := &targetGuard{current: 4_000_000}
	if got := g.next(estimate{bitrate: 1_000_000}, steadily(3_000_000), time.Unix(0, 0)); got != 4_000_000 {
		t.Fatalf("target %d after a decrease without overuse while sending 3 of 4 Mbit/s", got)
	}
}

func TestGuardBacksOffAStepWhenASenderThatJustStartedMovingSeesOveruse(t *testing.T) {
	g := &targetGuard{current: 2_500_000}
	got := g.next(estimate{bitrate: 450_000, overuse: true}, sent{recent: 3_000_000, sustained: 200_000}, time.Unix(0, 0))
	if want := int(appLimitedBackoff * 2_500_000); got != want {
		t.Fatalf("target %d after an overuse in the first second of movement, want %d", got, want)
	}
}

func TestGuardBacksOffAStepWhenAnAppLimitedSenderSeesOveruse(t *testing.T) {
	now := time.Unix(0, 0)
	g := &targetGuard{current: 8_000_000}
	got := g.next(estimate{bitrate: 600_000, overuse: true}, steadily(500_000), now)
	if want := int(appLimitedBackoff * 8_000_000); got != want {
		t.Fatalf("target %d after an overuse while sending 0.5 of 8 Mbit/s, want %d", got, want)
	}
	if again := g.next(estimate{bitrate: 500_000, overuse: true}, steadily(500_000), now.Add(backoffInterval/2)); again != got {
		t.Fatalf("target %d after a second overuse within %v, want it held at %d", again, backoffInterval, got)
	}
	later := g.next(estimate{bitrate: 500_000, overuse: true}, steadily(500_000), now.Add(backoffInterval))
	if want := int(appLimitedBackoff * float64(got)); later != want {
		t.Fatalf("target %d after an overuse %v later, want %d", later, backoffInterval, want)
	}
}

func TestGuardKeepsTheEstimateWhenABackoffStepWouldFallBelowIt(t *testing.T) {
	g := &targetGuard{current: 1_000_000}
	if got := g.next(estimate{bitrate: 900_000, overuse: true}, steadily(100_000), time.Unix(0, 0)); got != 900_000 {
		t.Fatalf("target %d, want the estimate 900 kbit/s", got)
	}
}

func TestGuardHoldsAnAppLimitedTargetThroughADecreaseWithoutOveruse(t *testing.T) {
	g := &targetGuard{current: 6_000_000}
	if got := g.next(estimate{bitrate: 2_000_000}, steadily(500_000), time.Unix(0, 0)); got != 6_000_000 {
		t.Fatalf("target %d after a decrease without overuse while sending 0.5 Mbit/s", got)
	}
}

func TestGuardFollowsTheEstimateOnALossyLink(t *testing.T) {
	g := &targetGuard{current: 2_000_000}
	if got := g.next(estimate{bitrate: 300_000, loss: appLimitedLoss}, steadily(200_000), time.Unix(0, 0)); got != 300_000 {
		t.Fatalf("target %d after a decrease with %.0f%% loss", got, 100*appLimitedLoss)
	}
}

func TestEstimateReadsUsageAndLossFromTheEstimatorStats(t *testing.T) {
	e := estimateOf(1_000_000, map[string]any{"usage": "overuse", "averageLoss": 0.03})
	if !e.overuse || e.loss != 0.03 || e.bitrate != 1_000_000 {
		t.Fatalf("estimate %+v", e)
	}
	if estimateOf(1, map[string]any{"usage": "normal"}).overuse {
		t.Fatal("normal usage read as overuse")
	}
}

func TestSentRateCountsTheLastSecond(t *testing.T) {
	now := time.Unix(100, 0)
	var r sentRate
	r.add(now, 50_000)
	r.add(now.Add(500*time.Millisecond), 50_000)
	if got := r.bitrate(now.Add(900 * time.Millisecond)); got != 800_000 {
		t.Fatalf("%d bit/s after 100 kB within a second", got)
	}
	if got := r.bitrate(now.Add(1200 * time.Millisecond)); got != 400_000 {
		t.Fatalf("%d bit/s once the first 50 kB is over a second old", got)
	}
	if got := r.bitrate(now.Add(10 * time.Second)); got != 0 {
		t.Fatalf("%d bit/s ten seconds later", got)
	}
}

func TestSentRateIsSustainedOnlyOnceTwoSecondsRunCarryIt(t *testing.T) {
	now := time.Unix(100, 0)
	var r sentRate
	for tenth := range 25 {
		at := now.Add(time.Duration(tenth) * 100 * time.Millisecond)
		r.add(at, 12_500)
		want := 0
		if tenth >= 19 {
			want = 1_000_000
		} else if tenth >= 10 {
			want = (tenth - 9) * 100_000
		}
		if got := r.sustained(at); got != want {
			t.Fatalf("sustained %d bit/s after %d tenths of a second at 1 Mbit/s, want %d", got, tenth+1, want)
		}
	}
	if got := r.sustained(now.Add(3500 * time.Millisecond)); got != 0 {
		t.Fatalf("sustained %d bit/s a second after the sender stopped", got)
	}
}
