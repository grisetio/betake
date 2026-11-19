package rtc

import (
	"errors"
	"io"
	"sync"
	"testing"
	"testing/synctest"
	"time"

	"github.com/pion/interceptor"
	"github.com/pion/rtp"
)

const packetBytes = 1200

func TestBucketLetsAFrameUpToItsDepthLeaveAtOnce(t *testing.T) {
	now := time.Unix(0, 0)
	b := newBucket(8_000_000, now)
	if want := pacingFactor * 8_000_000 / 8 * burstWindow.Seconds(); b.depth() != want {
		t.Fatalf("depth %v, want %v", b.depth(), want)
	}
	sent := 0
	for b.ready(now) {
		b.spend(packetBytes)
		sent += packetBytes
	}
	if float64(sent) < b.depth() || float64(sent) >= b.depth()+packetBytes {
		t.Fatalf("a full bucket let %d bytes out at once, depth %v", sent, b.depth())
	}
}

func TestBucketReleasesDebtInSpacedBursts(t *testing.T) {
	now := time.Unix(0, 0)
	b := newBucket(8_000_000, now)
	debt := 50 * packetBytes
	b.spend(int(b.depth()) + debt)
	repaid := now.Add(time.Duration(float64(debt) / b.rate * float64(time.Second)))
	next := b.next()
	if wait := next.Sub(repaid); wait < releaseSpacing-time.Microsecond || wait > releaseSpacing+time.Microsecond {
		t.Fatalf("the next release comes %v after the debt is repaid, want %v", wait, releaseSpacing)
	}
	if b.ready(repaid.Add(-time.Millisecond)) {
		t.Fatal("the bucket is ready before its debt is repaid")
	}
	burst := 0
	for b.ready(next) {
		b.spend(packetBytes)
		burst += packetBytes
	}
	if want := b.rate * releaseSpacing.Seconds(); float64(burst) < want || float64(burst) >= want+packetBytes {
		t.Fatalf("a release carried %d bytes, want %v", burst, want)
	}
	if gap := b.next().Sub(next); gap < releaseSpacing {
		t.Fatalf("releases are %v apart, want at least %v", gap, releaseSpacing)
	}
}

func TestBucketPacesNoSlowerThanItsFloor(t *testing.T) {
	b := newBucket(100_000, time.Unix(0, 0))
	if b.rate != pacingFloor/8 {
		t.Fatalf("rate %v bytes/s at a 100 kbit/s target, want the floor %v", b.rate, pacingFloor/8)
	}
	b.setBitrate(4_000_000)
	if b.rate != pacingFactor*4_000_000/8 {
		t.Fatalf("rate %v bytes/s at a 4 Mbit/s target", b.rate)
	}
}

type sentPacket struct {
	at       time.Time
	sequence uint16
}

type recorder struct {
	mu   sync.Mutex
	sent []sentPacket
	fail bool
}

func (r *recorder) Write(header *rtp.Header, _ []byte, _ interceptor.Attributes) (int, error) {
	r.mu.Lock()
	defer r.mu.Unlock()
	if r.fail {
		return 0, errors.New("closed transport")
	}
	r.sent = append(r.sent, sentPacket{time.Now(), header.SequenceNumber})
	return 0, nil
}

func (r *recorder) count() int {
	r.mu.Lock()
	defer r.mu.Unlock()
	return len(r.sent)
}

func (r *recorder) waitFor(t *testing.T, n int, within time.Duration) []sentPacket {
	t.Helper()
	deadline := time.Now().Add(within)
	for r.count() < n {
		if time.Now().After(deadline) {
			t.Fatalf("%d of %d packets left within %v", r.count(), n, within)
		}
		time.Sleep(time.Millisecond)
	}
	r.mu.Lock()
	defer r.mu.Unlock()
	return append([]sentPacket(nil), r.sent...)
}

func writeFrame(t *testing.T, p *pacer, first uint16, packets int, attributes interceptor.Attributes) {
	t.Helper()
	payload := make([]byte, packetBytes-12)
	for i := range packets {
		header := rtp.Header{Version: 2, SSRC: 1, SequenceNumber: first + uint16(i)}
		if _, err := p.Write(&header, payload, attributes); err != nil {
			t.Fatal(err)
		}
	}
}

func newRecordedPacer(t *testing.T, bitrate int) (*pacer, *recorder) {
	p := newPacer(bitrate)
	t.Cleanup(func() { p.Close() })
	r := &recorder{}
	p.AddStream(1, r)
	return p, r
}

func TestPacerSendsAFrameThatFitsItsBurstAtOnce(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		p, r := newRecordedPacer(t, 8_000_000)
		start := time.Now()
		writeFrame(t, p, 0, 40, nil)
		sent := r.waitFor(t, 40, time.Second)
		if spread := sent[len(sent)-1].at.Sub(start); spread != 0 {
			t.Fatalf("a 48 kB frame took %v to leave a pacer at an 8 Mbit/s target", spread)
		}
		for i, packet := range sent {
			if packet.sequence != uint16(i) {
				t.Fatalf("packet %d left as %d", i, packet.sequence)
			}
		}
	})
}

func TestPacerSpreadsAFrameBeyondItsBurstInSpacedReleases(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		p, r := newRecordedPacer(t, 1_000_000)
		writeFrame(t, p, 0, 30, nil)
		sent := r.waitFor(t, 30, 2*time.Second)
		var releases [][]sentPacket
		for _, packet := range sent {
			if n := len(releases); n > 0 && packet.at.Sub(releases[n-1][0].at) < releaseSpacing/2 {
				releases[n-1] = append(releases[n-1], packet)
				continue
			}
			releases = append(releases, []sentPacket{packet})
		}
		if len(releases) < 3 {
			t.Fatalf("36 kB at a 1 Mbit/s target left in %d releases", len(releases))
		}
		for i := 1; i < len(releases); i++ {
			if gap := releases[i][0].at.Sub(releases[i-1][0].at); gap < releaseSpacing-time.Millisecond {
				t.Fatalf("releases %d and %d are %v apart", i-1, i, gap)
			}
		}
		elapsed := sent[len(sent)-1].at.Sub(sent[0].at)
		bytes := float64((len(sent) - len(releases[0])) * packetBytes)
		if rate := bytes / elapsed.Seconds(); rate > 1.3*pacingFloor/8 {
			t.Fatalf("the pacer drained at %.0f bytes/s, above its %d bit/s floor", rate, pacingFloor)
		}
	})
}

type resend struct {
	mu       sync.Mutex
	owners   int
	finished []bool
}

func (r *resend) Retain() {
	r.mu.Lock()
	r.owners++
	r.mu.Unlock()
}

func (r *resend) Release(sent bool) {
	r.mu.Lock()
	r.owners--
	r.finished = append(r.finished, sent)
	r.mu.Unlock()
}

func (r *resend) state() (int, []bool) {
	r.mu.Lock()
	defer r.mu.Unlock()
	return r.owners, append([]bool(nil), r.finished...)
}

type resendKey struct{}

func TestPacerHoldsARetransmissionUntilItLeaves(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		p, r := newRecordedPacer(t, 1_000_000)
		writeFrame(t, p, 0, 30, nil)
		owner := &resend{owners: 1}
		writeFrame(t, p, 100, 1, interceptor.Attributes{resendKey{}: owner})
		if owners, _ := owner.state(); owners != 2 {
			t.Fatalf("a queued retransmission has %d owners, want 2", owners)
		}
		r.waitFor(t, 31, 2*time.Second)
		if owners, finished := owner.state(); owners != 1 || len(finished) != 1 || !finished[0] {
			t.Fatalf("after leaving, the retransmission has %d owners and releases %v", owners, finished)
		}
	})
}

func TestPacerReleasesWhatItHoldsWhenClosed(t *testing.T) {
	p, _ := newRecordedPacer(t, 1_000_000)
	writeFrame(t, p, 0, 30, nil)
	owner := &resend{owners: 1}
	writeFrame(t, p, 100, 1, interceptor.Attributes{resendKey{}: owner})
	p.Close()
	if owners, finished := owner.state(); owners != 1 || len(finished) != 1 || finished[0] {
		t.Fatalf("after closing, the retransmission has %d owners and releases %v", owners, finished)
	}
	header := rtp.Header{Version: 2, SSRC: 1}
	if _, err := p.Write(&header, nil, nil); !errors.Is(err, io.ErrClosedPipe) {
		t.Fatalf("writing to a closed pacer returned %v", err)
	}
}

func TestPacerReportsARetransmissionItCouldNotSend(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		p, r := newRecordedPacer(t, 8_000_000)
		r.fail = true
		owner := &resend{owners: 1}
		writeFrame(t, p, 0, 1, interceptor.Attributes{resendKey{}: owner})
		deadline := time.Now().Add(time.Second)
		for {
			if _, finished := owner.state(); len(finished) == 1 {
				if finished[0] {
					t.Fatal("a failed retransmission was released as sent")
				}
				return
			}
			if time.Now().After(deadline) {
				t.Fatal("the pacer never released a retransmission it failed to send")
			}
			time.Sleep(time.Millisecond)
		}
	})
}
