package access

import (
	"context"
	"errors"
	"net"
	"sync"
	"time"

	"tailscale.com/client/tailscale/apitype"
	"tailscale.com/ipn/ipnstate"
	"tailscale.com/tailcfg"
)

type Verdict int

const (
	Allowed Verdict = iota
	Unknown
	OtherUser
	Tagged
	Itself
	NodeTagged
	NodeUnknown
)

func (v Verdict) String() string {
	switch v {
	case Allowed:
		return "allowed"
	case Unknown:
		return "unknown peer"
	case OtherUser:
		return "another user"
	case Tagged:
		return "tagged peer"
	case Itself:
		return "the node itself"
	case NodeTagged:
		return "this node is tagged"
	case NodeUnknown:
		return "this node has no owner yet"
	}
	return "unrecognised verdict"
}

type Node struct {
	Owner  tailcfg.UserID
	ID     tailcfg.StableNodeID
	Tagged bool
}

func NodeFromStatus(self *ipnstate.PeerStatus) Node {
	if self == nil {
		return Node{}
	}
	return Node{
		Owner:  self.UserID,
		ID:     self.ID,
		Tagged: self.Tags != nil && self.Tags.Len() > 0,
	}
}

func Decide(node Node, peer *apitype.WhoIsResponse) Verdict {
	switch {
	case node.Tagged:
		return NodeTagged
	case node.Owner.IsZero() || node.ID.IsZero():
		return NodeUnknown
	case peer == nil || peer.Node == nil || peer.UserProfile == nil:
		return Unknown
	case peer.Node.IsTagged():
		return Tagged
	case peer.Node.StableID == node.ID:
		return Itself
	case peer.Node.User != node.Owner || peer.UserProfile.ID != node.Owner:
		return OtherUser
	}
	return Allowed
}

type WhoIs func(ctx context.Context, remoteAddr string) (*apitype.WhoIsResponse, error)

type Conn struct {
	net.Conn
	Peer *apitype.WhoIsResponse
}

const whoIsTimeout = 5 * time.Second

type Listener struct {
	inner    net.Listener
	node     func() Node
	whoIs    WhoIs
	refused  func(Verdict)
	accepted chan *Conn
	done     chan struct{}
	once     sync.Once
	err      error
}

func Gate(inner net.Listener, node func() Node, whoIs WhoIs, refused func(Verdict)) *Listener {
	listener := &Listener{
		inner:    inner,
		node:     node,
		whoIs:    whoIs,
		refused:  refused,
		accepted: make(chan *Conn),
		done:     make(chan struct{}),
	}
	go listener.run()
	return listener
}

func (l *Listener) run() {
	for {
		conn, err := l.inner.Accept()
		if err != nil {
			l.stop(err)
			return
		}
		go l.check(conn)
	}
}

func (l *Listener) check(conn net.Conn) {
	ctx, cancel := context.WithTimeout(context.Background(), whoIsTimeout)
	defer cancel()
	peer, err := l.whoIs(ctx, conn.RemoteAddr().String())
	if err != nil {
		peer = nil
	}
	if verdict := Decide(l.node(), peer); verdict != Allowed {
		conn.Close()
		l.refused(verdict)
		return
	}
	select {
	case l.accepted <- &Conn{Conn: conn, Peer: peer}:
	case <-l.done:
		conn.Close()
	}
}

func (l *Listener) stop(err error) {
	l.once.Do(func() {
		if errors.Is(err, net.ErrClosed) || err == nil {
			err = net.ErrClosed
		}
		l.err = err
		close(l.done)
	})
}

func (l *Listener) Accept() (net.Conn, error) {
	select {
	case conn := <-l.accepted:
		return conn, nil
	case <-l.done:
		return nil, l.err
	}
}

func (l *Listener) Close() error {
	err := l.inner.Close()
	l.stop(net.ErrClosed)
	return err
}

func (l *Listener) Addr() net.Addr {
	return l.inner.Addr()
}
