package rtc

import (
	"io"
	"maps"
	"sync"
	"time"

	"github.com/pion/interceptor"
	"github.com/pion/rtp"
)

const (
	pacingFactor   = 2.5
	pacingFloor    = 2_000_000
	burstWindow    = 40 * time.Millisecond
	releaseSpacing = 10 * time.Millisecond
	sentWindow     = time.Second
	sentSlots      = 10
	sentHistory    = 2 * sentSlots
)

type bucket struct {
	rate   float64
	tokens float64
	at     time.Time
}

func newBucket(bitrate int, now time.Time) bucket {
	b := bucket{at: now}
	b.setBitrate(bitrate)
	b.tokens = b.depth()
	return b
}

func (b *bucket) setBitrate(bitrate int) {
	b.rate = max(pacingFactor*float64(bitrate), pacingFloor) / 8
}

func (b *bucket) depth() float64 { return b.rate * burstWindow.Seconds() }

func (b *bucket) refill(now time.Time) {
	if now.After(b.at) {
		b.tokens = min(b.depth(), b.tokens+b.rate*now.Sub(b.at).Seconds())
		b.at = now
	}
}

func (b *bucket) ready(now time.Time) bool {
	b.refill(now)
	return b.tokens > 0
}

func (b *bucket) spend(bytes int) { b.tokens -= float64(bytes) }

func (b *bucket) next() time.Time {
	owed := b.rate*releaseSpacing.Seconds() - b.tokens
	return b.at.Add(time.Duration(owed / b.rate * float64(time.Second)))
}

type sentRate struct {
	slots [sentHistory]int
	slot  int64
}

func (r *sentRate) slotOf(now time.Time) int64 {
	return now.UnixNano() / int64(sentWindow/sentSlots)
}

func (r *sentRate) advance(now time.Time) {
	slot := r.slotOf(now)
	for gap := min(slot-r.slot, sentHistory); gap > 0; gap-- {
		r.slots[(slot-gap+1)%sentHistory] = 0
	}
	r.slot = max(r.slot, slot)
}

func (r *sentRate) add(now time.Time, bytes int) {
	r.advance(now)
	r.slots[r.slot%sentHistory] += bytes
}

func (r *sentRate) window(back int64) int {
	total := 0
	for slot := r.slot - back - sentSlots + 1; slot <= r.slot-back; slot++ {
		total += r.slots[(slot%sentHistory+sentHistory)%sentHistory]
	}
	return int(float64(total*8) / sentWindow.Seconds())
}

func (r *sentRate) bitrate(now time.Time) int {
	r.advance(now)
	return r.window(0)
}

func (r *sentRate) sustained(now time.Time) int {
	r.advance(now)
	return min(r.window(0), r.window(sentSlots))
}

type resendOwner interface {
	Retain()
	Release(sent bool)
}

func resendOf(attributes interceptor.Attributes) resendOwner {
	for _, value := range attributes {
		if owner, ok := value.(resendOwner); ok {
			return owner
		}
	}
	return nil
}

type pacedPacket struct {
	header     rtp.Header
	payload    []byte
	attributes interceptor.Attributes
	resend     resendOwner
}

func (p pacedPacket) size() int { return p.header.MarshalSize() + len(p.payload) }

func (p pacedPacket) release(sent bool) {
	if p.resend != nil {
		p.resend.Release(sent)
	}
}

type pacer struct {
	mu      sync.Mutex
	bucket  bucket
	sent    sentRate
	queue   []pacedPacket
	writers map[uint32]interceptor.RTPWriter
	wake    chan struct{}
	done    chan struct{}
	closed  bool
}

func newPacer(bitrate int) *pacer {
	p := &pacer{
		bucket:  newBucket(bitrate, time.Now()),
		writers: map[uint32]interceptor.RTPWriter{},
		wake:    make(chan struct{}, 1),
		done:    make(chan struct{}),
	}
	go p.run()
	return p
}

func (p *pacer) AddStream(ssrc uint32, writer interceptor.RTPWriter) {
	p.mu.Lock()
	defer p.mu.Unlock()
	p.writers[ssrc] = writer
}

func (p *pacer) SetTargetBitrate(int) {}

func (p *pacer) pace(bitrate int) {
	p.mu.Lock()
	defer p.mu.Unlock()
	p.bucket.refill(time.Now())
	p.bucket.setBitrate(bitrate)
	p.bucket.tokens = min(p.bucket.tokens, p.bucket.depth())
}

func (p *pacer) sentBitrate(now time.Time) sent {
	p.mu.Lock()
	defer p.mu.Unlock()
	return sent{recent: p.sent.bitrate(now), sustained: p.sent.sustained(now)}
}

func (p *pacer) Write(header *rtp.Header, payload []byte, attributes interceptor.Attributes) (int, error) {
	packet := pacedPacket{
		header:     header.Clone(),
		payload:    append([]byte(nil), payload...),
		attributes: maps.Clone(attributes),
		resend:     resendOf(attributes),
	}
	p.mu.Lock()
	if p.closed {
		p.mu.Unlock()
		return 0, io.ErrClosedPipe
	}
	if packet.resend != nil {
		packet.resend.Retain()
	}
	p.queue = append(p.queue, packet)
	p.mu.Unlock()
	select {
	case p.wake <- struct{}{}:
	default:
	}
	return packet.size(), nil
}

func (p *pacer) due(now time.Time) ([]pacedPacket, time.Duration) {
	p.mu.Lock()
	defer p.mu.Unlock()
	var out []pacedPacket
	for len(p.queue) > 0 && p.bucket.ready(now) {
		p.bucket.spend(p.queue[0].size())
		p.sent.add(now, p.queue[0].size())
		out = append(out, p.queue[0])
		p.queue = p.queue[1:]
	}
	if len(p.queue) == 0 {
		p.queue = nil
		return out, 0
	}
	return out, max(p.bucket.next().Sub(now), time.Millisecond)
}

func (p *pacer) run() {
	timer := time.NewTimer(time.Hour)
	timer.Stop()
	for {
		select {
		case <-p.done:
			timer.Stop()
			return
		case <-p.wake:
		case <-timer.C:
		}
		ready, wait := p.due(time.Now())
		for _, packet := range ready {
			p.send(packet)
		}
		if wait > 0 {
			timer.Reset(wait)
		}
	}
}

func (p *pacer) send(packet pacedPacket) {
	p.mu.Lock()
	writer := p.writers[packet.header.SSRC]
	p.mu.Unlock()
	if writer == nil {
		packet.release(false)
		return
	}
	_, err := writer.Write(&packet.header, packet.payload, packet.attributes)
	packet.release(err == nil)
}

func (p *pacer) Close() error {
	p.mu.Lock()
	if p.closed {
		p.mu.Unlock()
		return nil
	}
	p.closed = true
	queue := p.queue
	p.queue = nil
	close(p.done)
	p.mu.Unlock()
	for _, packet := range queue {
		packet.release(false)
	}
	return nil
}
