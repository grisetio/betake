package claimtest

import (
	"net/http"
	"net/netip"
	"sync"

	"tailscale.com/tailcfg"

	"live-web/tailnet/internal/claim"
)

const PasskeyPage = "passkey assertion page"

type Fake struct {
	mu      sync.Mutex
	granted map[string]claim.Viewer
	opened  map[string]bool
	revoked chan string
}

func New() *Fake {
	return &Fake{granted: map[string]claim.Viewer{}, opened: map[string]bool{}, revoked: make(chan string, 8)}
}

func (f *Fake) Grant(handoff string, node tailcfg.StableNodeID, addresses ...netip.Addr) {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.granted[handoff] = claim.Viewer{Node: node, Addresses: addresses}
}

func (f *Fake) Revoke(handoff string) {
	f.mu.Lock()
	delete(f.granted, handoff)
	f.mu.Unlock()
	f.revoked <- handoff
}

func (f *Fake) Opened(handoff string) bool {
	f.mu.Lock()
	defer f.mu.Unlock()
	return f.opened[handoff]
}

func (f *Fake) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	w.Header().Set("Content-Type", "text/plain; charset=utf-8")
	w.Write([]byte(PasskeyPage))
}

func (f *Fake) Viewer(r *http.Request, handoff string) (claim.Viewer, error) {
	f.mu.Lock()
	defer f.mu.Unlock()
	viewer, ok := f.granted[handoff]
	peer := claim.PeerFrom(r.Context())
	if !ok || !f.opened[handoff] || peer == nil || peer.Node.StableID != viewer.Node {
		return claim.Viewer{}, claim.ErrUnclaimed
	}
	return viewer, nil
}

func (f *Fake) Open(handoff string) {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.opened[handoff] = true
}

func (f *Fake) Close(handoff string) {
	f.mu.Lock()
	defer f.mu.Unlock()
	delete(f.opened, handoff)
	delete(f.granted, handoff)
}

func (f *Fake) Revoked() <-chan string { return f.revoked }
