package claim

import (
	"context"
	"errors"
	"net/http"
	"net/netip"

	"tailscale.com/client/tailscale/apitype"
	"tailscale.com/tailcfg"
)

var ErrUnclaimed = errors.New("this request holds no claim on the handoff")

type Viewer struct {
	Node      tailcfg.StableNodeID
	Addresses []netip.Addr
}

type peerKey struct{}

func WithPeer(ctx context.Context, peer *apitype.WhoIsResponse) context.Context {
	return context.WithValue(ctx, peerKey{}, peer)
}

func PeerFrom(ctx context.Context) *apitype.WhoIsResponse {
	peer, _ := ctx.Value(peerKey{}).(*apitype.WhoIsResponse)
	if peer == nil || peer.Node == nil {
		return nil
	}
	return peer
}

type Claims interface {
	http.Handler
	Viewer(r *http.Request, handoff string) (Viewer, error)
	Open(handoff string)
	Close(handoff string)
	Revoked() <-chan string
}

type Refuse struct{}

func (Refuse) ServeHTTP(w http.ResponseWriter, r *http.Request) { http.NotFound(w, r) }

func (Refuse) Viewer(*http.Request, string) (Viewer, error) { return Viewer{}, ErrUnclaimed }

func (Refuse) Open(string) {}

func (Refuse) Close(string) {}

func (Refuse) Revoked() <-chan string { return nil }
