package claim

import (
	"context"
	"errors"
	"net/http"
	"net/http/httptest"
	"testing"

	"tailscale.com/client/tailscale/apitype"
	"tailscale.com/tailcfg"
)

var _ Claims = Refuse{}

func TestRefuseClaimsNothing(t *testing.T) {
	r := httptest.NewRequest(http.MethodGet, "https://view.example.ts.net/h/abc/", nil)
	r = r.WithContext(WithPeer(r.Context(), &apitype.WhoIsResponse{Node: &tailcfg.Node{StableID: "nPhone"}}))
	if _, err := (Refuse{}).Viewer(r, "abc"); !errors.Is(err, ErrUnclaimed) {
		t.Fatalf("Viewer = %v, want %v", err, ErrUnclaimed)
	}
	w := httptest.NewRecorder()
	(Refuse{}).ServeHTTP(w, r)
	if w.Code != http.StatusNotFound {
		t.Fatalf("ServeHTTP = %d", w.Code)
	}
	if (Refuse{}).Revoked() != nil {
		t.Fatal("Refuse revokes")
	}
}

func TestPeerFromNeedsANode(t *testing.T) {
	if PeerFrom(context.Background()) != nil {
		t.Fatal("peer without WithPeer")
	}
	if PeerFrom(WithPeer(context.Background(), &apitype.WhoIsResponse{})) != nil {
		t.Fatal("peer without a node")
	}
}
