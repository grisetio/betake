package serve

import (
	"context"
	"strings"
	"time"

	"tailscale.com/ipn"
	"tailscale.com/ipn/ipnstate"

	"live-web/tailnet/internal/pipe"
)

type NodeState string

const (
	NodeStarting   NodeState = "starting"
	NodeRunning    NodeState = "running"
	NodeOffline    NodeState = "offline"
	NodeNeedsLogin NodeState = "needs_login"
	NodeNeedsSetup NodeState = "needs_setup"
)

type Node struct {
	Type       string     `json:"type"`
	State      NodeState  `json:"state"`
	Tagged     bool       `json:"tagged"`
	KeyExpiry  *time.Time `json:"key_expiry,omitempty"`
	Registered bool       `json:"registered"`
}

func NodeOf(status *ipnstate.Status, registered bool) Node {
	report := Node{Type: "node", State: stateOf(status), Registered: registered}
	if status == nil || status.Self == nil {
		return report
	}
	report.Tagged = status.Self.Tags != nil && status.Self.Tags.Len() > 0
	if expiry := status.Self.KeyExpiry; expiry != nil && !expiry.IsZero() {
		utc := expiry.UTC().Truncate(time.Second)
		report.KeyExpiry = &utc
	}
	return report
}

func stateOf(status *ipnstate.Status) NodeState {
	if status == nil {
		return NodeStarting
	}
	switch status.BackendState {
	case ipn.Running.String():
		if status.CurrentTailnet == nil || !status.CurrentTailnet.MagicDNSEnabled || len(status.CertDomains) == 0 {
			return NodeNeedsSetup
		}
		return NodeRunning
	case ipn.NeedsLogin.String(), ipn.NeedsMachineAuth.String():
		return NodeNeedsLogin
	case ipn.Stopped.String():
		return NodeOffline
	}
	return NodeStarting
}

func (n Node) Final() bool {
	return n.Tagged || n.State == NodeNeedsLogin || n.State == NodeNeedsSetup
}

func (n Node) Serves() bool {
	return n.State == NodeRunning && !n.Tagged
}

func (n Node) Same(other Node) bool {
	if n.State != other.State || n.Tagged != other.Tagged || n.Registered != other.Registered {
		return false
	}
	if n.KeyExpiry == nil || other.KeyExpiry == nil {
		return n.KeyExpiry == other.KeyExpiry
	}
	return n.KeyExpiry.Equal(*other.KeyExpiry)
}

func HostOf(status *ipnstate.Status) string {
	if status == nil || status.Self == nil {
		return ""
	}
	return strings.TrimSuffix(status.Self.DNSName, ".")
}

type StatusSource interface {
	StatusWithoutPeers(ctx context.Context) (*ipnstate.Status, error)
}

func AwaitNode(ctx context.Context, source StatusSource, broker *pipe.Conn, poll time.Duration) (Node, error) {
	ticker := time.NewTicker(poll)
	defer ticker.Stop()
	var last *Node
	for {
		status, err := source.StatusWithoutPeers(ctx)
		if err == nil {
			report := NodeOf(status, false)
			if last == nil || !report.Same(*last) {
				if err := broker.Send(report); err != nil {
					return report, err
				}
				last = &report
			}
			if report.Serves() || report.Final() {
				return report, nil
			}
		}
		select {
		case <-ctx.Done():
			return Node{}, ctx.Err()
		case <-ticker.C:
		}
	}
}

func Receive(conn *pipe.Conn) (<-chan pipe.Frame, <-chan struct{}) {
	frames := make(chan pipe.Frame, 64)
	done := make(chan struct{})
	go func() {
		defer close(frames)
		defer close(done)
		for {
			frame, err := conn.Read()
			if err != nil {
				return
			}
			frames <- frame
		}
	}()
	return frames, done
}
