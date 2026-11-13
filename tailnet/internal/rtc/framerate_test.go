package rtc

import (
	"testing"
	"time"

	"github.com/pion/rtcp"
)

var feedbackStart = time.Unix(1_700_000_000, 0)

func lossyCap() *frameRateCap {
	c := &frameRateCap{}
	c.loss(feedbackStart)
	return c
}

func TestFrameRateStaysUncappedOnAShortRoundTrip(t *testing.T) {
	c := lossyCap()
	for range 20 {
		if fps, changed := c.observe(feedbackStart, 85*time.Millisecond); changed {
			t.Fatalf("a 85ms round trip capped the frame rate at %d", fps)
		}
	}
}

func TestFrameRateStaysUncappedOnALongRoundTripWithoutLoss(t *testing.T) {
	var c frameRateCap
	for range 20 {
		if fps, changed := c.observe(feedbackStart, 450*time.Millisecond); changed {
			t.Fatalf("a 450ms round trip without loss capped the frame rate at %d", fps)
		}
	}
}

func TestFrameRateFollowsALongRoundTripThatLosesPackets(t *testing.T) {
	for rtt, want := range map[time.Duration]int{
		320 * time.Millisecond: 30,
		450 * time.Millisecond: 15,
	} {
		c := lossyCap()
		fps, changed := c.observe(feedbackStart, rtt)
		if !changed || fps != want {
			t.Fatalf("a lossy %v round trip gave %d fps (changed %v), want %d", rtt, fps, changed, want)
		}
		for range 3 {
			if _, changed := c.observe(feedbackStart, rtt); changed {
				t.Fatalf("a steady %v round trip changed the cap", rtt)
			}
		}
	}
}

func TestFrameRateReturnsOnceLossIsForgotten(t *testing.T) {
	c := lossyCap()
	c.observe(feedbackStart, 450*time.Millisecond)
	if _, changed := c.observe(feedbackStart.Add(lossMemory-time.Second), 450*time.Millisecond); changed {
		t.Fatalf("the cap lifted to %d while the loss was still remembered", c.current)
	}
	fps, changed := c.observe(feedbackStart.Add(lossMemory), 450*time.Millisecond)
	if !changed || fps != 60 {
		t.Fatalf("a link that stopped losing packets gave %d fps (changed %v), want 60", fps, changed)
	}
}

func TestFrameRateRisesOnlyWellBelowTheStep(t *testing.T) {
	c := lossyCap()
	c.observe(feedbackStart, 450*time.Millisecond)
	if c.current != 15 {
		t.Fatalf("a lossy 450ms round trip gave %d fps, want 15", c.current)
	}
	c.smoothed = 390 * time.Millisecond
	if _, changed := c.observe(feedbackStart, 390*time.Millisecond); changed {
		t.Fatalf("a round trip just inside the 30 fps step raised the cap to %d", c.current)
	}
	for range 30 {
		c.observe(feedbackStart, 60*time.Millisecond)
	}
	if c.current != 60 {
		t.Fatalf("a recovered round trip left the cap at %d", c.current)
	}
}

func TestFrameRateKeepsAFloorOnAVeryLongRoundTrip(t *testing.T) {
	c := lossyCap()
	if fps, _ := c.observe(feedbackStart, 2*time.Second); fps != 15 {
		t.Fatalf("a lossy 2s round trip gave %d fps, want 15", fps)
	}
}

func TestLossIsReadFromRetransmissionRequestsAndReceiverReports(t *testing.T) {
	for name, feedback := range map[string]struct {
		packets []rtcp.Packet
		lossy   bool
	}{
		"a retransmission request": {[]rtcp.Packet{&rtcp.TransportLayerNack{}}, true},
		"a report of lost packets": {[]rtcp.Packet{&rtcp.ReceiverReport{Reports: []rtcp.ReceptionReport{{FractionLost: 3}}}}, true},
		"a clean report":           {[]rtcp.Packet{&rtcp.ReceiverReport{Reports: []rtcp.ReceptionReport{{}}}}, false},
		"a keyframe request":       {[]rtcp.Packet{&rtcp.PictureLossIndication{}}, false},
	} {
		if got := reportsLoss(feedback.packets); got != feedback.lossy {
			t.Errorf("%s read as loss %v, want %v", name, got, feedback.lossy)
		}
	}
}
