package rtctest

import (
	"net"
	"net/netip"
	"os"
	"sync"
	"time"
)

const inboxDatagrams = 4096

type datagram struct {
	data []byte
	from net.Addr
}

type Net struct {
	mu      sync.Mutex
	inboxes map[netip.AddrPort]chan datagram
	port    uint16
}

func NewNet() *Net {
	return &Net{inboxes: map[netip.AddrPort]chan datagram{}, port: 40000}
}

func (n *Net) Listen() *MemoryConn {
	n.mu.Lock()
	defer n.mu.Unlock()
	n.port++
	addr := netip.AddrPortFrom(netip.MustParseAddr("127.0.0.1"), n.port)
	inbox := make(chan datagram, inboxDatagrams)
	n.inboxes[addr] = inbox
	return &MemoryConn{net: n, addr: net.UDPAddrFromAddrPort(addr), inbox: inbox, closed: make(chan struct{})}
}

func (n *Net) deliver(to net.Addr, d datagram) {
	udp, ok := to.(*net.UDPAddr)
	if !ok {
		return
	}
	n.mu.Lock()
	inbox := n.inboxes[udp.AddrPort()]
	n.mu.Unlock()
	select {
	case inbox <- d:
	default:
	}
}

type MemoryConn struct {
	net      *Net
	addr     *net.UDPAddr
	inbox    chan datagram
	closed   chan struct{}
	once     sync.Once
	mu       sync.Mutex
	deadline time.Time
}

func (c *MemoryConn) ReadFrom(buffer []byte) (int, net.Addr, error) {
	c.mu.Lock()
	deadline := c.deadline
	c.mu.Unlock()
	var expired <-chan time.Time
	if !deadline.IsZero() {
		timer := time.NewTimer(time.Until(deadline))
		defer timer.Stop()
		expired = timer.C
	}
	select {
	case <-c.closed:
		return 0, nil, net.ErrClosed
	default:
	}
	select {
	case d := <-c.inbox:
		return copy(buffer, d.data), d.from, nil
	case <-c.closed:
		return 0, nil, net.ErrClosed
	case <-expired:
		return 0, nil, os.ErrDeadlineExceeded
	}
}

func (c *MemoryConn) WriteTo(data []byte, addr net.Addr) (int, error) {
	select {
	case <-c.closed:
		return 0, net.ErrClosed
	default:
	}
	c.net.deliver(addr, datagram{data: append([]byte(nil), data...), from: c.addr})
	return len(data), nil
}

func (c *MemoryConn) Close() error {
	c.once.Do(func() { close(c.closed) })
	return nil
}

func (c *MemoryConn) LocalAddr() net.Addr { return c.addr }

func (c *MemoryConn) SetDeadline(deadline time.Time) error { return c.SetReadDeadline(deadline) }

func (c *MemoryConn) SetReadDeadline(deadline time.Time) error {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.deadline = deadline
	return nil
}

func (c *MemoryConn) SetWriteDeadline(time.Time) error { return nil }
