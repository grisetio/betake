package view

import (
	"context"
	"net/netip"

	"tailscale.com/client/tailscale/apitype"
)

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

func addressesOf(peer *apitype.WhoIsResponse) []netip.Addr {
	addresses := make([]netip.Addr, 0, len(peer.Node.Addresses))
	for _, prefix := range peer.Node.Addresses {
		addresses = append(addresses, prefix.Addr())
	}
	return addresses
}
