package access

import (
	"context"
	"errors"
	"net"
	"testing"
	"time"

	"tailscale.com/client/tailscale/apitype"
	"tailscale.com/ipn/ipnstate"
	"tailscale.com/tailcfg"
	"tailscale.com/types/views"
)

const (
	owner   tailcfg.UserID       = 7
	visitor tailcfg.UserID       = 9
	nodeID  tailcfg.StableNodeID = "nViewNode"
)

var node = Node{Owner: owner, ID: nodeID}

func peer(user tailcfg.UserID, id tailcfg.StableNodeID, tags ...string) *apitype.WhoIsResponse {
	return &apitype.WhoIsResponse{
		Node:        &tailcfg.Node{StableID: id, User: user, Tags: tags},
		UserProfile: &tailcfg.UserProfile{ID: user},
	}
}

func TestDecide(t *testing.T) {
	cases := []struct {
		name string
		node Node
		peer *apitype.WhoIsResponse
		want Verdict
	}{
		{"owner's phone", node, peer(owner, "nPhone"), Allowed},
		{"host's system node", node, peer(owner, "nHostMac"), Allowed},
		{"another user", node, peer(visitor, "nTheirs"), OtherUser},
		{"tagged server", node, peer(owner, "nServer", "tag:server"), Tagged},
		{"the node itself", node, peer(owner, nodeID), Itself},
		{"unknown peer", node, nil, Unknown},
		{"answer without a profile", node, &apitype.WhoIsResponse{Node: &tailcfg.Node{StableID: "nPhone", User: owner}}, Unknown},
		{"profile disagrees with node", node, &apitype.WhoIsResponse{
			Node:        &tailcfg.Node{StableID: "nPhone", User: owner},
			UserProfile: &tailcfg.UserProfile{ID: visitor},
		}, OtherUser},
		{"node tagged", Node{Owner: owner, ID: nodeID, Tagged: true}, peer(owner, "nPhone"), NodeTagged},
		{"node not signed in", Node{}, peer(owner, "nPhone"), NodeUnknown},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			if got := Decide(c.node, c.peer); got != c.want {
				t.Fatalf("Decide = %v, want %v", got, c.want)
			}
		})
	}
}

func TestNodeFromStatus(t *testing.T) {
	tags := views.SliceOf([]string{"tag:server"})
	got := NodeFromStatus(&ipnstate.PeerStatus{ID: nodeID, UserID: owner, Tags: &tags})
	if got != (Node{Owner: owner, ID: nodeID, Tagged: true}) {
		t.Fatalf("NodeFromStatus = %+v", got)
	}
	if NodeFromStatus(nil) != (Node{}) {
		t.Fatal("NodeFromStatus(nil) is not the zero node")
	}
}

func TestGateServesOnlyAllowedPeers(t *testing.T) {
	inner, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	answers := make(chan *apitype.WhoIsResponse, 2)
	refusals := make(chan Verdict, 2)
	gate := Gate(inner, func() Node { return node }, func(context.Context, string) (*apitype.WhoIsResponse, error) {
		answer := <-answers
		if answer == nil {
			return nil, errors.New("no such peer")
		}
		return answer, nil
	}, func(v Verdict) { refusals <- v })
	defer gate.Close()

	answers <- peer(visitor, "nTheirs")
	refusedConn := dial(t, inner.Addr())
	if v := receive(t, refusals); v != OtherUser {
		t.Fatalf("refusal = %v, want %v", v, OtherUser)
	}
	refusedConn.SetReadDeadline(time.Now().Add(2 * time.Second))
	if _, err := refusedConn.Read(make([]byte, 1)); err == nil {
		t.Fatal("refused connection stayed open")
	}

	answers <- peer(owner, "nPhone")
	dial(t, inner.Addr())
	accepted, err := gate.Accept()
	if err != nil {
		t.Fatal(err)
	}
	if got := accepted.(*Conn).Peer.Node.StableID; got != "nPhone" {
		t.Fatalf("accepted peer = %v", got)
	}
	accepted.Close()

	gate.Close()
	if _, err := gate.Accept(); !errors.Is(err, net.ErrClosed) {
		t.Fatalf("Accept after Close = %v", err)
	}
}

func dial(t *testing.T, addr net.Addr) net.Conn {
	t.Helper()
	conn, err := net.Dial("tcp", addr.String())
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { conn.Close() })
	return conn
}

func receive[T any](t *testing.T, values <-chan T) T {
	t.Helper()
	select {
	case value := <-values:
		return value
	case <-time.After(5 * time.Second):
		t.Fatal("timed out")
		panic("unreachable")
	}
}
