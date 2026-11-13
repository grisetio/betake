package rtc

import (
	"testing"
	"time"

	"github.com/pion/rtcp"
)

func TestKeyframeGateHoldsRequestsWhileAKeyframeCrosses(t *testing.T) {
	gate := &keyframeGate{target: func() int { return 150_000 }, rtt: 400 * time.Millisecond}
	start := time.Now()
	if !gate.ask(start) {
		t.Fatal("the first request was held")
	}
	if gate.ask(start.Add(200 * time.Millisecond)) {
		t.Fatal("a request before the keyframe was written passed")
	}
	written := start.Add(300 * time.Millisecond)
	gate.sent(written, 15_000)
	crossing := 800*time.Millisecond + 400*time.Millisecond + keyframeSlack
	if gate.ask(written.Add(crossing - 10*time.Millisecond)) {
		t.Fatal("a request while the keyframe crossed the link passed")
	}
	if !gate.ask(written.Add(crossing + 10*time.Millisecond)) {
		t.Fatal("a request after the keyframe arrived was held")
	}
}

func TestKeyframeGateRepeatsAnUnansweredRequest(t *testing.T) {
	gate := &keyframeGate{target: func() int { return 150_000 }}
	start := time.Now()
	gate.ask(start)
	if !gate.ask(start.Add(keyframeAnswerWait + time.Millisecond)) {
		t.Fatal("an unanswered request was never repeated")
	}
}

func TestKeyframeGateMeasuresRoundTripFromReceiverReports(t *testing.T) {
	gate := &keyframeGate{target: func() int { return 150_000 }}
	now := time.Now()
	sentReport := ntpMiddle(now.Add(-500 * time.Millisecond))
	held := uint32(100 * time.Millisecond * (1 << 16) / time.Second)
	gate.measure(now, []rtcp.Packet{&rtcp.ReceiverReport{Reports: []rtcp.ReceptionReport{{LastSenderReport: sentReport, Delay: held}}}})
	if gate.rtt < 395*time.Millisecond || gate.rtt > 405*time.Millisecond {
		t.Fatalf("round trip %v, want 400ms", gate.rtt)
	}
}
