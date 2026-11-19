package rtctest

import (
	"encoding/binary"
	"net"
	"sync"
	"sync/atomic"
	"time"
)

func rtpSequence(datagram []byte) (uint16, bool) {
	if len(datagram) < 12 || datagram[0]>>6 != 2 {
		return 0, false
	}
	if kind := datagram[1] & 0x7f; kind >= 64 && kind <= 95 {
		return 0, false
	}
	return binary.BigEndian.Uint16(datagram[2:4]), true
}

type lossy struct {
	net.PacketConn
	drop    func(uint16) bool
	mu      sync.Mutex
	dropped map[uint16]bool
}

func Lossy(conn net.PacketConn, drop func(sequence uint16) bool) net.PacketConn {
	return &lossy{PacketConn: conn, drop: drop, dropped: map[uint16]bool{}}
}

func (l *lossy) WriteTo(datagram []byte, addr net.Addr) (int, error) {
	if sequence, ok := rtpSequence(datagram); ok {
		l.mu.Lock()
		first := !l.dropped[sequence]
		drop := first && l.drop(sequence)
		if drop {
			l.dropped[sequence] = true
		}
		l.mu.Unlock()
		if drop {
			return len(datagram), nil
		}
	}
	return l.PacketConn.WriteTo(datagram, addr)
}

type queued struct {
	datagram []byte
	addr     net.Addr
	due      time.Time
}

type Link struct {
	mu      sync.Mutex
	rate    float64
	delay   time.Duration
	queue   time.Duration
	busy    time.Time
	dropped int
}

func NewLink(bitsPerSecond int, delay, queue time.Duration) *Link {
	return &Link{rate: float64(bitsPerSecond), delay: delay, queue: queue}
}

func (l *Link) SetRate(bitsPerSecond int) {
	l.mu.Lock()
	l.rate = float64(bitsPerSecond)
	l.mu.Unlock()
}

func (l *Link) Dropped() int {
	l.mu.Lock()
	defer l.mu.Unlock()
	return l.dropped
}

type shaped struct {
	net.PacketConn
	link    *Link
	pending chan queued
	done    chan struct{}
	once    sync.Once
}

func Shaped(conn net.PacketConn, link *Link) net.PacketConn {
	s := &shaped{PacketConn: conn, link: link, pending: make(chan queued, 4096), done: make(chan struct{})}
	go s.run()
	return s
}

func (s *shaped) WriteTo(datagram []byte, addr net.Addr) (int, error) {
	now := time.Now()
	s.link.mu.Lock()
	start := s.link.busy
	if start.Before(now) {
		start = now
	}
	if start.Sub(now) > s.link.queue {
		s.link.dropped++
		s.link.mu.Unlock()
		return len(datagram), nil
	}
	s.link.busy = start.Add(time.Duration(float64(len(datagram)*8) / s.link.rate * float64(time.Second)))
	due := s.link.busy.Add(s.link.delay)
	s.link.mu.Unlock()
	select {
	case s.pending <- queued{append([]byte(nil), datagram...), addr, due}:
	case <-s.done:
	}
	return len(datagram), nil
}

func (s *shaped) run() {
	for {
		select {
		case <-s.done:
			return
		case next := <-s.pending:
			if wait := time.Until(next.due); wait > 0 {
				timer := time.NewTimer(wait)
				select {
				case <-s.done:
					timer.Stop()
					return
				case <-timer.C:
				}
			}
			s.PacketConn.WriteTo(next.datagram, next.addr)
		}
	}
}

func (s *shaped) Close() error {
	s.once.Do(func() { close(s.done) })
	return s.PacketConn.Close()
}

type Cut struct {
	net.PacketConn
	down atomic.Bool
}

func Cuttable(conn net.PacketConn) *Cut {
	return &Cut{PacketConn: conn}
}

func (c *Cut) Set(down bool) { c.down.Store(down) }

func (c *Cut) WriteTo(datagram []byte, addr net.Addr) (int, error) {
	if c.down.Load() {
		return len(datagram), nil
	}
	return c.PacketConn.WriteTo(datagram, addr)
}

func (c *Cut) ReadFrom(buffer []byte) (int, net.Addr, error) {
	for {
		n, addr, err := c.PacketConn.ReadFrom(buffer)
		if err != nil || !c.down.Load() {
			return n, addr, err
		}
	}
}
