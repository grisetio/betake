package shape

import (
	"io"
	"net"
	"sync"
	"time"
)

type Relay struct {
	listener net.Listener
	dial     func() (net.Conn, error)
	up       time.Duration
	down     time.Duration
	mu       sync.Mutex
	stalled  chan struct{}
	conns    map[*relayed]struct{}
	accepted []time.Time
	closed   bool
}

type relayed struct {
	client, server net.Conn
	opened         time.Time
}

func NewDelayedRelay(listener net.Listener, target string, up, down time.Duration) *Relay {
	return NewDelayedRelayVia(listener, func() (net.Conn, error) { return net.Dial("tcp", target) }, up, down)
}

func NewDelayedRelayVia(listener net.Listener, dial func() (net.Conn, error), up, down time.Duration) *Relay {
	r := &Relay{listener: listener, dial: dial, up: up, down: down, conns: map[*relayed]struct{}{}}
	go r.accept()
	return r
}

func (r *Relay) Addr() net.Addr { return r.listener.Addr() }

func (r *Relay) Accepted() []time.Time {
	r.mu.Lock()
	defer r.mu.Unlock()
	return append([]time.Time(nil), r.accepted...)
}

func (r *Relay) Open() int {
	r.mu.Lock()
	defer r.mu.Unlock()
	return len(r.conns)
}

func (r *Relay) Stall(duration time.Duration) {
	r.mu.Lock()
	gate := make(chan struct{})
	if r.stalled != nil {
		close(r.stalled)
	}
	r.stalled = gate
	r.mu.Unlock()
	time.AfterFunc(duration, func() {
		r.mu.Lock()
		defer r.mu.Unlock()
		if r.stalled == gate {
			close(gate)
			r.stalled = nil
		}
	})
}

func (r *Relay) wait() {
	r.mu.Lock()
	gate := r.stalled
	r.mu.Unlock()
	if gate != nil {
		<-gate
	}
}

func (r *Relay) Reset() int {
	r.mu.Lock()
	conns := r.conns
	r.conns = map[*relayed]struct{}{}
	r.mu.Unlock()
	for c := range conns {
		c.abort()
	}
	return len(conns)
}

func (c *relayed) abort() {
	for _, conn := range []net.Conn{c.client, c.server} {
		if conn == nil {
			continue
		}
		if tcp, ok := conn.(*net.TCPConn); ok {
			tcp.SetLinger(0)
		}
		conn.Close()
	}
}

func (r *Relay) Close() error {
	r.mu.Lock()
	r.closed = true
	if r.stalled != nil {
		close(r.stalled)
		r.stalled = nil
	}
	r.mu.Unlock()
	err := r.listener.Close()
	r.Reset()
	return err
}

func (r *Relay) accept() {
	for {
		client, err := r.listener.Accept()
		if err != nil {
			return
		}
		c := &relayed{client: client, opened: time.Now()}
		r.mu.Lock()
		if r.closed {
			r.mu.Unlock()
			client.Close()
			return
		}
		r.accepted = append(r.accepted, time.Now())
		r.conns[c] = struct{}{}
		r.mu.Unlock()
		go r.serve(c)
	}
}

func (r *Relay) forget(c *relayed) {
	r.mu.Lock()
	delete(r.conns, c)
	r.mu.Unlock()
}

func (r *Relay) serve(c *relayed) {
	defer r.forget(c)
	r.wait()
	server, err := r.dial()
	if err != nil {
		c.abort()
		return
	}
	r.mu.Lock()
	_, live := r.conns[c]
	c.server = server
	r.mu.Unlock()
	if !live {
		c.abort()
		return
	}
	done := make(chan struct{}, 2)
	handshaken := c.opened.Add(r.up + r.down)
	go func() { r.copy(server, c.client, r.up, handshaken); done <- struct{}{} }()
	go func() { r.copy(c.client, server, r.down, time.Time{}); done <- struct{}{} }()
	<-done
	c.client.Close()
	server.Close()
	<-done
}

type chunk struct {
	data []byte
	due  time.Time
}

func (r *Relay) copy(to io.Writer, from io.Reader, delay time.Duration, notBefore time.Time) {
	if delay == 0 {
		r.forward(to, from)
		return
	}
	chunks := make(chan chunk, 1024)
	go func() {
		defer close(chunks)
		buffer := make([]byte, 32<<10)
		for {
			n, err := from.Read(buffer)
			if n > 0 {
				chunks <- chunk{append([]byte(nil), buffer[:n]...), later(time.Now(), notBefore).Add(delay)}
			}
			if err != nil {
				return
			}
		}
	}()
	for c := range chunks {
		time.Sleep(time.Until(c.due))
		r.wait()
		if _, err := to.Write(c.data); err != nil {
			for range chunks {
			}
			return
		}
	}
}

func later(a, b time.Time) time.Time {
	if b.After(a) {
		return b
	}
	return a
}

func (r *Relay) forward(to io.Writer, from io.Reader) {
	buffer := make([]byte, 32<<10)
	for {
		n, err := from.Read(buffer)
		if n > 0 {
			r.wait()
			if _, werr := to.Write(buffer[:n]); werr != nil {
				return
			}
		}
		if err != nil {
			return
		}
	}
}
