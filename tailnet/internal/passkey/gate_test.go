package passkey

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"net/netip"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/go-webauthn/webauthn/protocol"
	"tailscale.com/client/tailscale/apitype"
	"tailscale.com/tailcfg"

	"betake/tailnet/internal/claim"
)

const (
	rpID   = "view.example-tailnet.ts.net"
	origin = "https://" + rpID
)

type clock struct {
	mu     sync.Mutex
	now    time.Time
	timers []timer
}

type timer struct {
	due time.Time
	f   func()
}

func (c *clock) Now() time.Time {
	c.mu.Lock()
	defer c.mu.Unlock()
	return c.now
}

func (c *clock) AfterFunc(d time.Duration, f func()) {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.timers = append(c.timers, timer{due: c.now.Add(d), f: f})
}

func (c *clock) advance(d time.Duration) {
	c.mu.Lock()
	c.now = c.now.Add(d)
	var due []func()
	pending := c.timers[:0]
	for _, t := range c.timers {
		if c.now.Before(t.due) {
			pending = append(pending, t)
		} else {
			due = append(due, t.f)
		}
	}
	c.timers = pending
	c.mu.Unlock()
	for _, f := range due {
		f()
	}
}

type fixture struct {
	t     *testing.T
	gate  *Gate
	store *Store
	clock *clock
}

func newFixture(t *testing.T) *fixture {
	t.Helper()
	dir, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	store, err := OpenStore(dir, rpID)
	if err != nil {
		t.Fatal(err)
	}
	c := &clock{now: time.Date(2026, 11, 12, 9, 0, 0, 0, time.UTC)}
	gate, err := New(Config{Store: store, RPID: rpID, Origin: origin, Now: c.Now, AfterFunc: c.AfterFunc})
	if err != nil {
		t.Fatal(err)
	}
	return &fixture{t: t, gate: gate, store: store, clock: c}
}

func device(id tailcfg.StableNodeID, address string) *apitype.WhoIsResponse {
	return &apitype.WhoIsResponse{
		Node:        &tailcfg.Node{StableID: id, User: 7, Addresses: []netip.Prefix{netip.MustParsePrefix(address + "/32")}},
		UserProfile: &tailcfg.UserProfile{ID: 7},
	}
}

var (
	phone  = device("nPhone", "100.64.0.2")
	laptop = device("nLaptop", "100.64.0.3")
)

type call struct {
	method string
	path   string
	body   []byte
	peer   *apitype.WhoIsResponse
	cookie *http.Cookie
	origin string
}

func (f *fixture) request(c call) *http.Request {
	request := httptest.NewRequest(c.method, "https://"+rpID+c.path, bytes.NewReader(c.body))
	if c.method == http.MethodPost {
		request.Header.Set("Content-Type", "application/json")
		request.Header.Set("Origin", origin)
		if c.origin != "" {
			request.Header.Set("Origin", c.origin)
		}
	}
	if c.cookie != nil {
		request.AddCookie(c.cookie)
	}
	if c.peer != nil {
		request = request.WithContext(claim.WithPeer(request.Context(), c.peer))
	}
	return request
}

func (f *fixture) do(c call) *httptest.ResponseRecorder {
	recorder := httptest.NewRecorder()
	f.gate.ServeHTTP(recorder, f.request(c))
	return recorder
}

func (f *fixture) post(path string, body any, peer *apitype.WhoIsResponse, cookie *http.Cookie) *httptest.ResponseRecorder {
	raw, ok := body.([]byte)
	if !ok {
		var err error
		if raw, err = json.Marshal(body); err != nil {
			f.t.Fatal(err)
		}
	}
	return f.do(call{method: http.MethodPost, path: path, body: raw, peer: peer, cookie: cookie})
}

func decode[T any](t *testing.T, recorder *httptest.ResponseRecorder) T {
	t.Helper()
	var value T
	if err := json.Unmarshal(recorder.Body.Bytes(), &value); err != nil {
		t.Fatalf("decoding %q: %v", recorder.Body.String(), err)
	}
	return value
}

func tokenOf(t *testing.T, link string) string {
	t.Helper()
	token, ok := strings.CutPrefix(link, origin+"/register/")
	if !ok {
		t.Fatalf("link %q is not a registration link on the node", link)
	}
	return token
}

var verified = ceremony{origin: origin, rpID: rpID, flags: flagUP | flagUV}

func (f *fixture) createAt(token string, a *authenticator, c ceremony, peer *apitype.WhoIsResponse) *httptest.ResponseRecorder {
	f.t.Helper()
	options := f.post("/register/"+token+"/options", nil, peer, nil)
	if options.Code != http.StatusOK {
		f.t.Fatalf("creation options = %d %s", options.Code, options.Body)
	}
	return f.post("/register/"+token+"/credential", a.create(f.t, decode[protocol.CredentialCreation](f.t, options), c), peer, nil)
}

func (f *fixture) register(a *authenticator) {
	f.t.Helper()
	offer, err := f.gate.OfferSetup()
	if err != nil {
		f.t.Fatal(err)
	}
	created := f.createAt(tokenOf(f.t, offer.Link), a, verified, phone)
	if created.Code != http.StatusOK {
		f.t.Fatalf("credential = %d %s", created.Code, created.Body)
	}
	submission := <-offer.Submitted
	if err := submission.Confirm("test device"); err != nil {
		f.t.Fatal(err)
	}
}

func (f *fixture) options(handoff string, purpose Purpose, peer *apitype.WhoIsResponse, cookie *http.Cookie) protocol.CredentialAssertion {
	f.t.Helper()
	response := f.post("/h/"+handoff+"/options", map[string]Purpose{"purpose": purpose}, peer, cookie)
	if response.Code != http.StatusOK {
		f.t.Fatalf("assertion options = %d %s", response.Code, response.Body)
	}
	return decode[protocol.CredentialAssertion](f.t, response)
}

func (f *fixture) claim(handoff string, a *authenticator, peer *apitype.WhoIsResponse) *http.Cookie {
	f.t.Helper()
	response := f.post("/h/"+handoff+"/assert", a.get(f.t, f.options(handoff, ToView, peer, nil), verified), peer, nil)
	if response.Code != http.StatusOK {
		f.t.Fatalf("assert = %d %s", response.Code, response.Body)
	}
	for _, cookie := range response.Result().Cookies() {
		if cookie.Name == cookieName {
			return cookie
		}
	}
	f.t.Fatal("no claim cookie")
	return nil
}

func (f *fixture) viewer(handoff string, peer *apitype.WhoIsResponse, cookie *http.Cookie) error {
	_, err := f.gate.Viewer(f.request(call{method: http.MethodGet, path: "/h/" + handoff + "/", peer: peer, cookie: cookie}), handoff)
	return err
}

func TestSetupRegistrationStoresOnlyAfterTheTerminalConfirmsTheCode(t *testing.T) {
	f := newFixture(t)
	offer, err := f.gate.OfferSetup()
	if err != nil {
		t.Fatal(err)
	}
	if offer.Expires != f.clock.Now().Add(10*time.Minute) {
		t.Fatalf("link expires at %v", offer.Expires)
	}
	token := tokenOf(t, offer.Link)
	if page := f.do(call{method: http.MethodGet, path: "/register/" + token, peer: phone}); page.Code != http.StatusOK {
		t.Fatalf("registration page = %d", page.Code)
	}
	options := f.post("/register/"+token+"/options", nil, phone, nil)
	creation := decode[protocol.CredentialCreation](t, options)
	selection := creation.Response.AuthenticatorSelection
	if creation.Response.RelyingParty.ID != rpID ||
		selection.ResidentKey != protocol.ResidentKeyRequirementRequired ||
		selection.UserVerification != protocol.VerificationRequired ||
		selection.AuthenticatorAttachment != "" ||
		creation.Response.Attestation != protocol.PreferNoAttestation {
		t.Fatalf("creation options = %+v", creation.Response)
	}
	if got := creation.Response.Parameters; len(got) != 2 || got[0].Algorithm != -7 || got[1].Algorithm != -257 {
		t.Fatalf("algorithms = %+v", got)
	}
	a := newAuthenticator(t)
	created := f.post("/register/"+token+"/credential", a.create(t, creation, verified), phone, nil)
	if created.Code != http.StatusOK {
		t.Fatalf("credential = %d %s", created.Code, created.Body)
	}
	shown := decode[map[string]string](t, created)["code"]
	submission := <-offer.Submitted
	if len(shown) != SetupCode || submission.Code != shown {
		t.Fatalf("page shows %q, terminal shows %q", shown, submission.Code)
	}
	if record, _ := f.store.Load(); len(record.Credentials) != 0 {
		t.Fatal("stored before the terminal confirmed")
	}
	if err := submission.Confirm("phone"); err != nil {
		t.Fatal(err)
	}
	record, _ := f.store.Load()
	if len(record.Credentials) != 1 || record.Credentials[0].Label != "phone" {
		t.Fatalf("store = %+v", record)
	}
	if state := decode[map[string]string](t, f.do(call{method: http.MethodGet, path: "/register/" + token + "/state", peer: phone})); state["state"] != string(Stored) {
		t.Fatalf("state = %v", state)
	}
}

func TestRefusedCodeStoresNothing(t *testing.T) {
	f := newFixture(t)
	offer, _ := f.gate.OfferSetup()
	f.createAt(tokenOf(t, offer.Link), newAuthenticator(t), verified, phone)
	(<-offer.Submitted).Refuse()
	if record, _ := f.store.Load(); len(record.Credentials) != 0 {
		t.Fatal("a refused code stored the passkey")
	}
}

func TestRegistrationLinkWorksOnce(t *testing.T) {
	f := newFixture(t)
	offer, _ := f.gate.OfferSetup()
	token := tokenOf(t, offer.Link)
	f.createAt(token, newAuthenticator(t), verified, phone)
	if page := f.do(call{method: http.MethodGet, path: "/register/" + token, peer: phone}); page.Code != http.StatusNotFound {
		t.Fatalf("used link page = %d", page.Code)
	}
	if options := f.post("/register/"+token+"/options", nil, laptop, nil); options.Code != http.StatusNotFound {
		t.Fatalf("used link options = %d", options.Code)
	}
}

func TestRegistrationLinkExpiresAfterTenMinutes(t *testing.T) {
	f := newFixture(t)
	offer, _ := f.gate.OfferSetup()
	token := tokenOf(t, offer.Link)
	f.clock.advance(10*time.Minute - time.Second)
	if page := f.do(call{method: http.MethodGet, path: "/register/" + token, peer: phone}); page.Code != http.StatusOK {
		t.Fatalf("page before expiry = %d", page.Code)
	}
	f.clock.advance(time.Second)
	if page := f.do(call{method: http.MethodGet, path: "/register/" + token, peer: phone}); page.Code != http.StatusNotFound {
		t.Fatalf("page at expiry = %d", page.Code)
	}
	if _, open := <-offer.Submitted; open {
		t.Fatal("an expired offer delivered a submission")
	}
}

func TestAnUnopenedRegistrationLinkEndsSetupsWaitAtExpiry(t *testing.T) {
	f := newFixture(t)
	offer, _ := f.gate.OfferSetup()
	f.clock.advance(LinkLifetime - time.Second)
	select {
	case <-offer.Submitted:
		t.Fatal("the offer ended before its link expired")
	default:
	}
	f.clock.advance(time.Second)
	select {
	case _, open := <-offer.Submitted:
		if open {
			t.Fatal("an expired offer delivered a submission")
		}
	default:
		t.Fatal("an unopened link kept setup waiting past its expiry")
	}
}

func TestRegistrationWithoutUserVerificationIsRefused(t *testing.T) {
	f := newFixture(t)
	offer, _ := f.gate.OfferSetup()
	created := f.createAt(tokenOf(t, offer.Link), newAuthenticator(t), ceremony{origin: origin, rpID: rpID, flags: flagUP}, phone)
	if created.Code != http.StatusForbidden {
		t.Fatalf("credential without UV = %d", created.Code)
	}
	if _, open := <-offer.Submitted; open {
		t.Fatal("a refused credential reached the terminal")
	}
}

func TestAssertionClaimsTheHandoffForTheNodeAndCookie(t *testing.T) {
	f := newFixture(t)
	a := newAuthenticator(t)
	f.register(a)
	f.gate.Open("h1")
	if err := f.viewer("h1", phone, nil); !errors.Is(err, claim.ErrUnclaimed) {
		t.Fatalf("Viewer before the assertion = %v", err)
	}
	cookie := f.claim("h1", a, phone)
	if !cookie.Secure || !cookie.HttpOnly || cookie.SameSite != http.SameSiteStrictMode || cookie.Path != "/h/h1/" {
		t.Fatalf("cookie = %+v", cookie)
	}
	viewer, err := f.gate.Viewer(f.request(call{method: http.MethodGet, path: "/h/h1/", peer: phone, cookie: cookie}), "h1")
	if err != nil {
		t.Fatal(err)
	}
	if viewer.Node != "nPhone" || len(viewer.Addresses) != 1 || viewer.Addresses[0] != netip.MustParseAddr("100.64.0.2") {
		t.Fatalf("viewer = %+v", viewer)
	}
	if err := f.viewer("h1", laptop, cookie); !errors.Is(err, claim.ErrUnclaimed) {
		t.Fatalf("the cookie from another node = %v", err)
	}
	if err := f.viewer("h1", phone, nil); !errors.Is(err, claim.ErrUnclaimed) {
		t.Fatalf("the node without its cookie = %v", err)
	}
	if err := f.viewer("h2", phone, cookie); !errors.Is(err, claim.ErrUnclaimed) {
		t.Fatalf("the cookie for another handoff = %v", err)
	}
}

func TestAssertionsAreRefused(t *testing.T) {
	zero := uint32(0)
	cases := []struct {
		name     string
		ceremony ceremony
	}{
		{"without user verification", ceremony{origin: origin, rpID: rpID, flags: flagUP}},
		{"without user presence", ceremony{origin: origin, rpID: rpID, flags: flagUV}},
		{"with the wrong origin", ceremony{origin: "https://elsewhere.example", rpID: rpID, flags: flagUP | flagUV}},
		{"with another port's origin", ceremony{origin: origin + ":8443", rpID: rpID, flags: flagUP | flagUV}},
		{"with the wrong RP ID", ceremony{origin: origin, rpID: "other.example-tailnet.ts.net", flags: flagUP | flagUV}},
		{"with the sign count going back to zero", ceremony{origin: origin, rpID: rpID, flags: flagUP | flagUV, count: &zero}},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			f := newFixture(t)
			a := newAuthenticator(t)
			f.register(a)
			f.gate.Open("h1")
			f.claim("h1", a, phone)
			f.gate.Close("h1")
			f.gate.Open("h1")
			response := f.post("/h/h1/assert", a.get(t, f.options("h1", ToView, phone, nil), c.ceremony), phone, nil)
			if response.Code != http.StatusForbidden || len(response.Result().Cookies()) != 0 {
				t.Fatalf("assert = %d, cookies %v", response.Code, response.Result().Cookies())
			}
		})
	}
}

func TestAReusedChallengeIsRefused(t *testing.T) {
	f := newFixture(t)
	a := newAuthenticator(t)
	f.register(a)
	f.gate.Open("h1")
	assertion := a.get(t, f.options("h1", ToView, phone, nil), verified)
	if first := f.post("/h/h1/assert", assertion, phone, nil); first.Code != http.StatusOK {
		t.Fatalf("first = %d", first.Code)
	}
	if again := f.post("/h/h1/assert", assertion, phone, nil); again.Code != http.StatusForbidden {
		t.Fatalf("replayed = %d", again.Code)
	}
}

func TestAChallengeServesOnlyItsHandoffAndPurpose(t *testing.T) {
	f := newFixture(t)
	a := newAuthenticator(t)
	f.register(a)
	f.gate.Open("h1")
	f.gate.Open("h2")
	if response := f.post("/h/h2/assert", a.get(t, f.options("h1", ToView, phone, nil), verified), phone, nil); response.Code != http.StatusForbidden {
		t.Fatalf("another handoff's challenge = %d", response.Code)
	}
}

func TestAChallengeExpires(t *testing.T) {
	f := newFixture(t)
	a := newAuthenticator(t)
	f.register(a)
	f.gate.Open("h1")
	options := f.options("h1", ToView, phone, nil)
	f.clock.advance(challengeLifetime)
	if response := f.post("/h/h1/assert", a.get(t, options, verified), phone, nil); response.Code != http.StatusForbidden {
		t.Fatalf("expired challenge = %d", response.Code)
	}
}

func TestZeroSignCountsAreAccepted(t *testing.T) {
	f := newFixture(t)
	a := newAuthenticator(t)
	f.register(a)
	f.gate.Open("h1")
	zero := uint32(0)
	for range 2 {
		response := f.post("/h/h1/assert", a.get(t, f.options("h1", ToView, phone, nil), ceremony{origin: origin, rpID: rpID, flags: flagUP | flagUV, count: &zero}), phone, nil)
		if response.Code != http.StatusOK {
			t.Fatalf("zero sign count = %d %s", response.Code, response.Body)
		}
	}
}

func TestAnotherDeviceTakesOverOnlyAfterRelease(t *testing.T) {
	f := newFixture(t)
	a := newAuthenticator(t)
	f.register(a)
	f.gate.Open("h1")
	cookie := f.claim("h1", a, phone)
	if response := f.post("/h/h1/assert", a.get(t, f.options("h1", ToView, laptop, nil), verified), laptop, nil); response.Code != http.StatusConflict {
		t.Fatalf("takeover before release = %d", response.Code)
	}
	if response := f.post("/h/h1/release", nil, laptop, cookie); response.Code != http.StatusForbidden {
		t.Fatalf("release from another node = %d", response.Code)
	}
	if response := f.post("/h/h1/release", nil, phone, cookie); response.Code != http.StatusOK {
		t.Fatalf("release = %d", response.Code)
	}
	if id := <-f.gate.Revoked(); id != "h1" {
		t.Fatalf("revoked %q", id)
	}
	if err := f.viewer("h1", phone, cookie); !errors.Is(err, claim.ErrUnclaimed) {
		t.Fatalf("Viewer after release = %v", err)
	}
	f.claim("h1", a, laptop)
}

func TestARemovedCredentialIsRefusedAtOnce(t *testing.T) {
	f := newFixture(t)
	a := newAuthenticator(t)
	f.register(a)
	f.gate.Open("h1")
	cookie := f.claim("h1", a, phone)
	if err := f.store.Remove(a.id); err != nil {
		t.Fatal(err)
	}
	if err := f.viewer("h1", phone, cookie); !errors.Is(err, claim.ErrUnclaimed) {
		t.Fatalf("Viewer after removal = %v", err)
	}
	if id := <-f.gate.Revoked(); id != "h1" {
		t.Fatalf("revoked %q", id)
	}
	if response := f.post("/h/h1/assert", a.get(t, f.options("h1", ToView, phone, nil), verified), phone, nil); response.Code != http.StatusForbidden {
		t.Fatalf("assertion with a removed passkey = %d", response.Code)
	}
}

func TestWatchRevokesAClaimWhoseCredentialWasRemovedElsewhere(t *testing.T) {
	f := newFixture(t)
	a := newAuthenticator(t)
	f.register(a)
	f.gate.Open("h1")
	f.claim("h1", a, phone)
	elsewhere, err := OpenStore(f.store.dir, rpID)
	if err != nil {
		t.Fatal(err)
	}
	if err := elsewhere.Remove(a.id); err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	go f.gate.Watch(ctx)
	select {
	case id := <-f.gate.Revoked():
		if id != "h1" {
			t.Fatalf("revoked %q", id)
		}
	case <-time.After(5 * time.Second):
		t.Fatal("Watch did not revoke the claim")
	}
}

func TestThePageBeforeTheAssertionIsTheSameForEveryHandoff(t *testing.T) {
	f := newFixture(t)
	f.gate.Open("first")
	f.gate.Open("second")
	first := f.do(call{method: http.MethodGet, path: "/h/first/", peer: phone})
	second := f.do(call{method: http.MethodGet, path: "/h/second/", peer: phone})
	if first.Code != http.StatusOK || !bytes.Equal(first.Body.Bytes(), second.Body.Bytes()) {
		t.Fatalf("pages differ: %d %d", first.Code, second.Code)
	}
	if bytes.Contains(first.Body.Bytes(), []byte("first")) {
		t.Fatal("the page names its handoff")
	}
	if closed := f.do(call{method: http.MethodGet, path: "/h/closed/", peer: phone}); closed.Code != http.StatusNotFound {
		t.Fatalf("a handoff that is not open = %d", closed.Code)
	}
}

func TestPostsNeedTheNodeOriginAndAPeer(t *testing.T) {
	f := newFixture(t)
	f.gate.Open("h1")
	body, _ := json.Marshal(map[string]Purpose{"purpose": ToView})
	if response := f.do(call{method: http.MethodPost, path: "/h/h1/options", body: body, peer: phone, origin: "https://evil.example"}); response.Code != http.StatusForbidden {
		t.Fatalf("foreign origin = %d", response.Code)
	}
	if response := f.do(call{method: http.MethodPost, path: "/h/h1/options", body: body}); response.Code != http.StatusForbidden {
		t.Fatalf("no WhoIs peer = %d", response.Code)
	}
}

func TestAddingADeviceNeedsAFreshAssertionAndConfirmationOnTheRegisteredDevice(t *testing.T) {
	f := newFixture(t)
	a := newAuthenticator(t)
	f.register(a)
	f.gate.Open("h1")
	cookie := f.claim("h1", a, phone)

	if response := f.post("/h/h1/devices/add", a.get(t, f.options("h1", ToView, phone, cookie), verified), phone, cookie); response.Code != http.StatusForbidden {
		t.Fatalf("add with a view challenge = %d", response.Code)
	}
	if response := f.post("/h/h1/devices/add", a.get(t, f.options("h1", ToAdd, phone, cookie), ceremony{origin: origin, rpID: rpID, flags: flagUP}), phone, cookie); response.Code != http.StatusForbidden {
		t.Fatalf("add without user verification = %d", response.Code)
	}
	if response := f.post("/h/h1/options", map[string]Purpose{"purpose": ToAdd}, laptop, nil); response.Code != http.StatusForbidden {
		t.Fatalf("add options without the claim = %d", response.Code)
	}

	added := f.post("/h/h1/devices/add", a.get(t, f.options("h1", ToAdd, phone, cookie), verified), phone, cookie)
	if added.Code != http.StatusOK {
		t.Fatalf("add = %d %s", added.Code, added.Body)
	}
	offer := decode[struct {
		Link  string   `json:"link"`
		Code  string   `json:"code"`
		Entry string   `json:"entry"`
		QR    []string `json:"qr"`
	}](t, added)
	if len(offer.Code) != AddCode || offer.Entry != origin+"/add" || len(offer.QR) == 0 {
		t.Fatalf("offer = %+v", offer)
	}

	entered := f.post("/add", map[string]string{"code": strings.ToLower(offer.Code)}, laptop, nil)
	if entered.Code != http.StatusOK {
		t.Fatalf("code entry = %d", entered.Code)
	}
	if again := f.post("/add", map[string]string{"code": offer.Code}, laptop, nil); again.Code != http.StatusNotFound {
		t.Fatalf("code reused = %d", again.Code)
	}
	if page := f.do(call{method: http.MethodGet, path: "/register/" + tokenOf(t, offer.Link), peer: laptop}); page.Code != http.StatusNotFound {
		t.Fatalf("the link after its code was used = %d", page.Code)
	}
	token := strings.TrimPrefix(decode[map[string]string](t, entered)["link"], "/register/")

	b := newAuthenticator(t)
	created := f.createAt(token, b, verified, laptop)
	if created.Code != http.StatusOK {
		t.Fatalf("new device credential = %d %s", created.Code, created.Body)
	}
	shown := decode[map[string]string](t, created)["code"]
	if pending := f.do(call{method: http.MethodGet, path: "/h/h1/devices/pending", peer: laptop}); pending.Code != http.StatusNotFound {
		t.Fatalf("pending without the claim = %d", pending.Code)
	}
	pending := decode[map[string]string](t, f.do(call{method: http.MethodGet, path: "/h/h1/devices/pending", peer: phone, cookie: cookie}))
	if pending["state"] != string(Submitted) || pending["code"] != shown {
		t.Fatalf("pending = %v, page shows %q", pending, shown)
	}
	if record, _ := f.store.Load(); len(record.Credentials) != 1 {
		t.Fatal("stored before the registered device confirmed")
	}
	if response := f.post("/h/h1/devices/confirm", map[string]bool{"accept": true}, phone, cookie); response.Code != http.StatusOK {
		t.Fatalf("confirm = %d", response.Code)
	}
	if record, _ := f.store.Load(); len(record.Credentials) != 2 {
		t.Fatalf("store = %+v", record.Credentials)
	}
	f.gate.Open("h2")
	f.claim("h2", b, laptop)
}

func TestAnAddLinkWorksOnce(t *testing.T) {
	f := newFixture(t)
	a := newAuthenticator(t)
	f.register(a)
	f.gate.Open("h1")
	cookie := f.claim("h1", a, phone)
	added := f.post("/h/h1/devices/add", a.get(t, f.options("h1", ToAdd, phone, cookie), verified), phone, cookie)
	token := tokenOf(t, decode[map[string]any](t, added)["link"].(string))
	f.createAt(token, newAuthenticator(t), verified, laptop)
	if options := f.post("/register/"+token+"/options", nil, laptop, nil); options.Code != http.StatusNotFound {
		t.Fatalf("second use = %d", options.Code)
	}
	f.clock.advance(LinkLifetime)
	if pending := f.do(call{method: http.MethodGet, path: "/h/h1/devices/pending", peer: phone, cookie: cookie}); pending.Code != http.StatusNotFound {
		t.Fatalf("pending after expiry = %d", pending.Code)
	}
}

func TestRemovingAnotherDeviceNeedsAFreshAssertion(t *testing.T) {
	f := newFixture(t)
	a := newAuthenticator(t)
	b := newAuthenticator(t)
	f.register(a)
	f.register(b)
	f.gate.Open("h1")
	f.gate.Open("h2")
	cookie := f.claim("h1", a, phone)
	other := f.claim("h2", b, laptop)
	stale := a.get(t, f.options("h1", ToView, phone, cookie), verified)
	if response := f.post("/h/h1/devices/remove", map[string]any{"id": encode(b.id), "credential": json.RawMessage(stale)}, phone, cookie); response.Code != http.StatusForbidden {
		t.Fatalf("remove with a view challenge = %d", response.Code)
	}
	fresh := a.get(t, f.options("h1", ToRemove, phone, cookie), verified)
	if response := f.post("/h/h1/devices/remove", map[string]any{"id": encode(b.id), "credential": json.RawMessage(fresh)}, phone, cookie); response.Code != http.StatusOK {
		t.Fatalf("remove = %d %s", response.Code, response.Body)
	}
	if err := f.viewer("h2", laptop, other); !errors.Is(err, claim.ErrUnclaimed) {
		t.Fatalf("the removed device still holds its view: %v", err)
	}
}

func TestStoreHoldsPublicKeysOwnerOnly(t *testing.T) {
	f := newFixture(t)
	f.register(newAuthenticator(t))
	info, err := os.Stat(filepath.Join(f.store.dir, storeName))
	if err != nil {
		t.Fatal(err)
	}
	if info.Mode().Perm() != 0o600 {
		t.Fatalf("store mode = %04o", info.Mode().Perm())
	}
	if err := os.Chmod(filepath.Join(f.store.dir, storeName), 0o644); err != nil {
		t.Fatal(err)
	}
	if _, err := f.store.Load(); err == nil {
		t.Fatal("loaded a store open to others")
	}
}

func TestAStoreForAnotherNameHoldsNoCredentials(t *testing.T) {
	f := newFixture(t)
	f.register(newAuthenticator(t))
	renamed, err := OpenStore(f.store.dir, "renamed.example-tailnet.ts.net")
	if err != nil {
		t.Fatal(err)
	}
	record, err := renamed.Load()
	if err != nil || len(record.Credentials) != 0 {
		t.Fatalf("renamed store = %+v, %v", record, err)
	}
	previous, stale, err := renamed.Stale()
	if err != nil || !stale || previous != rpID {
		t.Fatalf("Stale = %q %v %v", previous, stale, err)
	}
}
