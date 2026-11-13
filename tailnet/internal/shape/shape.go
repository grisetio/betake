package shape

import (
	"errors"
	"math/rand/v2"
	"net"
	"net/netip"
	"sync"
	"sync/atomic"
	"time"
)

type Link struct {
	DelayMS  float64 `json:"delay_ms"`
	JitterMS float64 `json:"jitter_ms"`
	Loss     float64 `json:"loss"`
	RateKbps float64 `json:"rate_kbps"`
	QueueMS  float64 `json:"queue_ms"`
	BurstB   int     `json:"burst_bytes"`
}

type Profile struct {
	Name string `json:"name"`
	Down Link   `json:"down"`
	Up   Link   `json:"up"`
	Seed uint64 `json:"seed"`
}

const DefaultBurstBytes = 1500

var ErrInvalidLink = errors.New("a link needs delay, jitter, queue >= 0, 0 <= loss < 1 and a positive rate")

func (l Link) Valid() bool {
	return l.DelayMS >= 0 && l.JitterMS >= 0 && l.QueueMS >= 0 && l.Loss >= 0 && l.Loss < 1 && l.RateKbps > 0 && l.BurstB >= 0
}

func (l Link) burst() float64 {
	if l.BurstB == 0 {
		return DefaultBurstBytes
	}
	return float64(l.BurstB)
}

type Verdict int

const (
	Delivered Verdict = iota
	LostAtRandom
	DroppedAtQueue
	Blackholed
)

type Schedule struct {
	link       Link
	rng        *rand.Rand
	tokens     float64
	lastDepart time.Duration
	lastArrive time.Duration
	started    bool
}

func NewSchedule(link Link, seed uint64) *Schedule {
	return &Schedule{link: link, rng: rand.New(rand.NewPCG(seed, seed^0x9e3779b97f4a7c15)), tokens: link.burst()}
}

func (s *Schedule) bytesPerSecond() float64 { return s.link.RateKbps * 1000 / 8 }

func (s *Schedule) Admit(at time.Duration, size int) (time.Duration, Verdict) {
	if s.link.Loss > 0 && s.rng.Float64() < s.link.Loss {
		return 0, LostAtRandom
	}
	rate := s.bytesPerSecond()
	start := at
	tokens := s.tokens
	if s.started {
		if s.lastDepart > start {
			start = s.lastDepart
		}
		tokens = min(s.link.burst(), s.tokens+rate*(start-s.lastDepart).Seconds())
	}
	depart := start
	if need := float64(size) - tokens; need > 0 {
		depart += time.Duration(need / rate * float64(time.Second))
		tokens = 0
	} else {
		tokens -= float64(size)
	}
	if queued := depart - at; float64(queued)/float64(time.Millisecond) > s.link.QueueMS {
		return 0, DroppedAtQueue
	}
	s.tokens, s.lastDepart, s.started = tokens, depart, true
	jitter := 0.0
	if s.link.JitterMS > 0 {
		jitter = (s.rng.Float64()*2 - 1) * s.link.JitterMS
	}
	arrive := depart + time.Duration((s.link.DelayMS+jitter)*float64(time.Millisecond))
	if arrive < depart {
		arrive = depart
	}
	if arrive < s.lastArrive {
		arrive = s.lastArrive
	}
	s.lastArrive = arrive
	return arrive, Delivered
}

type Counts struct {
	Packets        uint64 `json:"packets"`
	Bytes          uint64 `json:"bytes"`
	Delivered      uint64 `json:"delivered"`
	DeliveredBytes uint64 `json:"delivered_bytes"`
	LostAtRandom   uint64 `json:"lost_at_random"`
	DroppedAtQueue uint64 `json:"dropped_at_queue"`
	Blackholed     uint64 `json:"blackholed"`
}

type counter struct {
	packets, bytes, delivered, deliveredBytes, lost, dropped, blackholed atomic.Uint64
}

func (c *counter) count(size int, verdict Verdict) {
	c.packets.Add(1)
	c.bytes.Add(uint64(size))
	switch verdict {
	case Delivered:
		c.delivered.Add(1)
		c.deliveredBytes.Add(uint64(size))
	case LostAtRandom:
		c.lost.Add(1)
	case DroppedAtQueue:
		c.dropped.Add(1)
	case Blackholed:
		c.blackholed.Add(1)
	}
}

func (c *counter) snapshot() Counts {
	return Counts{
		Packets: c.packets.Load(), Bytes: c.bytes.Load(),
		Delivered: c.delivered.Load(), DeliveredBytes: c.deliveredBytes.Load(),
		LostAtRandom: c.lost.Load(), DroppedAtQueue: c.dropped.Load(), Blackholed: c.blackholed.Load(),
	}
}

type packet struct {
	data   []byte
	addr   net.Addr
	arrive time.Time
	err    error
}

type Datagram struct {
	At      time.Time
	Arrive  time.Time
	Inbound bool
	Verdict Verdict
	Data    []byte
}

type Conn struct {
	net.PacketConn
	epoch    time.Time
	trace    atomic.Pointer[func(Datagram)]
	mu       sync.Mutex
	down     *Schedule
	up       *Schedule
	downs    chan packet
	ups      chan packet
	closed   chan struct{}
	once     sync.Once
	downSeen counter
	upSeen   counter
	dark     time.Time
	banned   map[netip.AddrPort]bool
	latest   netip.AddrPort
}

const queuedPackets = 1 << 14

func Wrap(conn net.PacketConn, profile Profile) (*Conn, error) {
	if !profile.Down.Valid() || !profile.Up.Valid() {
		return nil, ErrInvalidLink
	}
	c := &Conn{
		PacketConn: conn,
		epoch:      time.Now(),
		down:       NewSchedule(profile.Down, profile.Seed),
		up:         NewSchedule(profile.Up, profile.Seed+1),
		downs:      make(chan packet, queuedPackets),
		ups:        make(chan packet, queuedPackets),
		closed:     make(chan struct{}),
		banned:     map[netip.AddrPort]bool{},
	}
	go c.send()
	go c.receive()
	return c, nil
}

func (c *Conn) Trace(observe func(Datagram)) {
	c.trace.Store(&observe)
}

func (c *Conn) observe(at, arrive time.Time, inbound bool, verdict Verdict, data []byte) {
	if observe := c.trace.Load(); observe != nil {
		(*observe)(Datagram{At: at, Arrive: arrive, Inbound: inbound, Verdict: verdict, Data: data})
	}
}

func (c *Conn) Counts() (down, up Counts) {
	return c.downSeen.snapshot(), c.upSeen.snapshot()
}

func (c *Conn) Blackout(duration time.Duration) {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.dark = time.Now().Add(duration)
}

func (c *Conn) BanLatest() (netip.AddrPort, bool) {
	c.mu.Lock()
	defer c.mu.Unlock()
	if !c.latest.IsValid() {
		return netip.AddrPort{}, false
	}
	c.banned[c.latest] = true
	return c.latest, true
}

func addrPort(addr net.Addr) netip.AddrPort {
	if udp, ok := addr.(*net.UDPAddr); ok {
		ap := udp.AddrPort()
		return netip.AddrPortFrom(ap.Addr().Unmap(), ap.Port())
	}
	return netip.AddrPort{}
}

func (c *Conn) admit(schedule *Schedule, size int, remote netip.AddrPort, inbound bool) (time.Time, Verdict) {
	c.mu.Lock()
	defer c.mu.Unlock()
	if inbound && !c.banned[remote] {
		c.latest = remote
	}
	if c.banned[remote] || time.Now().Before(c.dark) {
		return time.Time{}, Blackholed
	}
	arrive, verdict := schedule.Admit(time.Since(c.epoch), size)
	return c.epoch.Add(arrive), verdict
}

func (c *Conn) WriteTo(data []byte, addr net.Addr) (int, error) {
	select {
	case <-c.closed:
		return 0, net.ErrClosed
	default:
	}
	at := time.Now()
	arrive, verdict := c.admit(c.down, len(data), addrPort(addr), false)
	c.downSeen.count(len(data), verdict)
	c.observe(at, arrive, false, verdict, data)
	if verdict != Delivered {
		return len(data), nil
	}
	copied := append([]byte(nil), data...)
	select {
	case c.downs <- packet{data: copied, addr: addr, arrive: arrive}:
	default:
		c.downSeen.dropped.Add(1)
	}
	return len(data), nil
}

func (c *Conn) send() {
	for {
		select {
		case <-c.closed:
			return
		case p := <-c.downs:
			if wait := time.Until(p.arrive); wait > 0 {
				timer := time.NewTimer(wait)
				select {
				case <-c.closed:
					timer.Stop()
					return
				case <-timer.C:
				}
			}
			c.PacketConn.WriteTo(p.data, p.addr)
		}
	}
}

func (c *Conn) receive() {
	buffer := make([]byte, 64<<10)
	for {
		n, addr, err := c.PacketConn.ReadFrom(buffer)
		if err != nil {
			select {
			case c.ups <- packet{err: err}:
			case <-c.closed:
			}
			return
		}
		at := time.Now()
		arrive, verdict := c.admit(c.up, n, addrPort(addr), true)
		c.upSeen.count(n, verdict)
		c.observe(at, arrive, true, verdict, buffer[:n])
		if verdict != Delivered {
			continue
		}
		select {
		case c.ups <- packet{data: append([]byte(nil), buffer[:n]...), addr: addr, arrive: arrive}:
		case <-c.closed:
			return
		}
	}
}

func (c *Conn) ReadFrom(buffer []byte) (int, net.Addr, error) {
	select {
	case <-c.closed:
		return 0, nil, net.ErrClosed
	case p := <-c.ups:
		if p.err != nil {
			return 0, nil, p.err
		}
		if wait := time.Until(p.arrive); wait > 0 {
			timer := time.NewTimer(wait)
			select {
			case <-c.closed:
				timer.Stop()
				return 0, nil, net.ErrClosed
			case <-timer.C:
			}
		}
		return copy(buffer, p.data), p.addr, nil
	}
}

func (c *Conn) Close() error {
	c.once.Do(func() { close(c.closed) })
	return c.PacketConn.Close()
}
