package passkey

import (
	"bytes"
	"context"
	"crypto/subtle"
	"embed"
	"encoding/json"
	"errors"
	"io"
	"mime"
	"net/http"
	"strings"
	"sync"
	"time"

	"github.com/go-webauthn/webauthn/protocol"
	"github.com/go-webauthn/webauthn/protocol/webauthncose"
	"github.com/go-webauthn/webauthn/webauthn"

	"betake/tailnet/internal/claim"
)

//go:embed page
var page embed.FS

const (
	LinkLifetime      = 10 * time.Minute
	challengeLifetime = 2 * time.Minute
	watchInterval     = time.Second
	bodyBytes         = 64 << 10
	cookieName        = "__Secure-view"
	maxChallenges     = 64
	maxRegistrations  = 16
	maxWrongAddCodes  = 5
	revokedBuffer     = 64
	userName          = "viewer"
)

type Purpose string

const (
	ToView   Purpose = "view"
	ToAdd    Purpose = "add"
	ToRemove Purpose = "remove"
)

var (
	errStale    = errors.New("this passkey request expired or was already answered")
	errHeld     = errors.New("another device holds this view")
	errNotFound = errors.New("not found")
)

type Config struct {
	Store     *Store
	RPID      string
	Origin    string
	Now       func() time.Time
	AfterFunc func(time.Duration, func())
}

type installation struct{ record Record }

func (i installation) WebAuthnID() []byte          { return i.record.UserHandle }
func (i installation) WebAuthnName() string        { return userName }
func (i installation) WebAuthnDisplayName() string { return userName }
func (i installation) WebAuthnCredentials() []webauthn.Credential {
	credentials := make([]webauthn.Credential, len(i.record.Credentials))
	for n, entry := range i.record.Credentials {
		credentials[n] = entry.credential()
	}
	return credentials
}

type pendingChallenge struct {
	handoff string
	purpose Purpose
	session webauthn.SessionData
	expires time.Time
}

type holder struct {
	cookie     [32]byte
	viewer     claim.Viewer
	credential []byte
}

type handoffState struct {
	holder *holder
}

type kind int

const (
	setupKind kind = iota
	addKind
)

type State string

const (
	Waiting   State = "waiting"
	Submitted State = "submitted"
	Stored    State = "stored"
	Refused   State = "refused"
)

type registration struct {
	kind      kind
	handoff   string
	confirmer *holder
	addCode   string
	expires   time.Time
	session   *webauthn.SessionData
	used      bool
	state     State
	pending   *webauthn.Credential
	code      string
	label     string
	submitted chan Submission
}

type Submission struct {
	Code     string
	Provider string
	Device   string
	gate     *Gate
	key      [32]byte
}

func (s Submission) Confirm(label string) error {
	return s.gate.settle(s.key, true, label)
}

func (s Submission) Refuse() {
	s.gate.settle(s.key, false, "")
}

type Offer struct {
	Link      string
	Expires   time.Time
	Submitted <-chan Submission
}

type Gate struct {
	cfg Config
	web *webauthn.WebAuthn

	mu            sync.Mutex
	handoffs      map[string]*handoffState
	challenges    map[string]*pendingChallenge
	registrations map[[32]byte]*registration
	addCodes      map[string][32]byte
	wrongCodes    int
	revoked       chan string
}

var _ claim.Claims = (*Gate)(nil)

func New(cfg Config) (*Gate, error) {
	if cfg.Store == nil || cfg.RPID == "" || cfg.Origin == "" {
		return nil, errors.New("a passkey gate needs a store, a relying party ID and an origin")
	}
	if cfg.Store.rpID != cfg.RPID {
		return nil, errors.New("the passkey store belongs to another relying party")
	}
	if cfg.Now == nil {
		cfg.Now = time.Now
	}
	if cfg.AfterFunc == nil {
		cfg.AfterFunc = func(d time.Duration, f func()) { time.AfterFunc(d, f) }
	}
	web, err := webauthn.New(&webauthn.Config{
		RPID:          cfg.RPID,
		RPDisplayName: cfg.RPID,
		RPOrigins:     []string{cfg.Origin},
	})
	if err != nil {
		return nil, err
	}
	return &Gate{
		cfg:           cfg,
		web:           web,
		handoffs:      map[string]*handoffState{},
		challenges:    map[string]*pendingChallenge{},
		registrations: map[[32]byte]*registration{},
		addCodes:      map[string][32]byte{},
		revoked:       make(chan string, revokedBuffer),
	}, nil
}

func (g *Gate) Open(handoff string) {
	g.mu.Lock()
	defer g.mu.Unlock()
	if _, ok := g.handoffs[handoff]; !ok {
		g.handoffs[handoff] = &handoffState{}
	}
}

func (g *Gate) Close(handoff string) {
	g.mu.Lock()
	defer g.mu.Unlock()
	delete(g.handoffs, handoff)
	for key, c := range g.challenges {
		if c.handoff == handoff {
			delete(g.challenges, key)
		}
	}
	for key, reg := range g.registrations {
		if reg.kind == addKind && reg.handoff == handoff {
			g.dropRegistration(key)
		}
	}
}

func (g *Gate) Revoked() <-chan string { return g.revoked }

func (g *Gate) revoke(handoff string) {
	select {
	case g.revoked <- handoff:
	default:
		go func() { g.revoked <- handoff }()
	}
}

func (g *Gate) Watch(ctx context.Context) {
	ticker := time.NewTicker(watchInterval)
	defer ticker.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
		}
		record, err := g.cfg.Store.Load()
		if err != nil {
			continue
		}
		g.mu.Lock()
		g.dropRemoved(record)
		g.sweep()
		g.mu.Unlock()
	}
}

func (g *Gate) dropRemoved(record Record) {
	for id, state := range g.handoffs {
		if state.holder == nil {
			continue
		}
		if _, ok := record.find(state.holder.credential); !ok {
			state.holder = nil
			g.revoke(id)
		}
	}
}

func (g *Gate) sweep() {
	now := g.cfg.Now()
	for key, c := range g.challenges {
		if !now.Before(c.expires) {
			delete(g.challenges, key)
		}
	}
	for key, reg := range g.registrations {
		if !now.Before(reg.expires) {
			g.dropRegistration(key)
		}
	}
}

func (g *Gate) expire() {
	g.mu.Lock()
	defer g.mu.Unlock()
	g.sweep()
}

func (g *Gate) dropRegistration(key [32]byte) {
	reg := g.registrations[key]
	if reg == nil {
		return
	}
	if reg.addCode != "" {
		delete(g.addCodes, reg.addCode)
	}
	if reg.submitted != nil {
		close(reg.submitted)
		reg.submitted = nil
	}
	delete(g.registrations, key)
}

func (g *Gate) Viewer(r *http.Request, handoff string) (claim.Viewer, error) {
	record, err := g.cfg.Store.Load()
	if err != nil {
		return claim.Viewer{}, claim.ErrUnclaimed
	}
	g.mu.Lock()
	defer g.mu.Unlock()
	g.dropRemoved(record)
	held := g.holderOf(r, handoff)
	if held == nil {
		return claim.Viewer{}, claim.ErrUnclaimed
	}
	viewer := held.viewer
	viewer.Addresses = append(viewer.Addresses[:0:0], viewer.Addresses...)
	return viewer, nil
}

func (g *Gate) holderOf(r *http.Request, handoff string) *holder {
	state := g.handoffs[handoff]
	if state == nil || state.holder == nil {
		return nil
	}
	peer := claim.PeerFrom(r.Context())
	if peer == nil || peer.Node.StableID != state.holder.viewer.Node {
		return nil
	}
	cookie, err := r.Cookie(cookieName)
	if err != nil {
		return nil
	}
	presented := digest(cookie.Value)
	if subtle.ConstantTimeCompare(presented[:], state.holder.cookie[:]) != 1 {
		return nil
	}
	return state.holder
}

func (g *Gate) OfferSetup() (Offer, error) {
	g.mu.Lock()
	defer g.mu.Unlock()
	g.sweep()
	if len(g.registrations) >= maxRegistrations {
		return Offer{}, errors.New("too many registration links are open")
	}
	token := newToken()
	submitted := make(chan Submission, 1)
	expires := g.cfg.Now().Add(LinkLifetime)
	g.registrations[digest(token)] = &registration{
		kind:      setupKind,
		expires:   expires,
		state:     Waiting,
		submitted: submitted,
	}
	g.cfg.AfterFunc(LinkLifetime, g.expire)
	return Offer{Link: g.cfg.Origin + "/register/" + token, Expires: expires, Submitted: submitted}, nil
}

func (g *Gate) settle(key [32]byte, accept bool, label string) error {
	g.mu.Lock()
	reg := g.registrations[key]
	if reg == nil || reg.state != Submitted || !g.cfg.Now().Before(reg.expires) {
		g.mu.Unlock()
		return errStale
	}
	pending := reg.pending
	reg.pending = nil
	if !accept {
		reg.state = Refused
		g.mu.Unlock()
		return nil
	}
	g.mu.Unlock()
	err := g.cfg.Store.Add(entryFrom(pending, label, g.cfg.Now()))
	g.mu.Lock()
	defer g.mu.Unlock()
	if err != nil {
		reg.state = Refused
		return err
	}
	reg.state = Stored
	return nil
}

func (g *Gate) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	if claim.PeerFrom(r.Context()) == nil {
		http.Error(w, "forbidden", http.StatusForbidden)
		return
	}
	path := r.URL.Path
	switch {
	case path == "/add":
		g.serveAdd(w, r)
	case path == "/register/passkey.js" || path == "/register/passkey.css":
		g.asset(w, r, strings.TrimPrefix(path, "/register/"))
	case strings.HasPrefix(path, "/register/"):
		token, action, _ := strings.Cut(strings.TrimPrefix(path, "/register/"), "/")
		g.serveRegistration(w, r, token, action)
	case strings.HasPrefix(path, "/h/"):
		handoff, rest, ok := strings.Cut(strings.TrimPrefix(path, "/h/"), "/")
		if !ok || handoff == "" {
			http.NotFound(w, r)
			return
		}
		g.serveHandoff(w, r, handoff, rest)
	default:
		http.NotFound(w, r)
	}
}

var contentTypes = map[string]string{
	".html": "text/html; charset=utf-8",
	".js":   "text/javascript; charset=utf-8",
	".css":  "text/css; charset=utf-8",
}

func (g *Gate) asset(w http.ResponseWriter, r *http.Request, name string) {
	if r.Method != http.MethodGet {
		http.Error(w, "method not allowed", http.StatusMethodNotAllowed)
		return
	}
	body, err := page.ReadFile("page/" + name)
	if err != nil {
		http.NotFound(w, r)
		return
	}
	w.Header().Set("Content-Type", contentTypes[name[strings.LastIndexByte(name, '.'):]])
	w.Write(body)
}

func (g *Gate) posted(w http.ResponseWriter, r *http.Request) ([]byte, bool) {
	if r.Method != http.MethodPost {
		http.Error(w, "method not allowed", http.StatusMethodNotAllowed)
		return nil, false
	}
	if r.Header.Get("Origin") != g.cfg.Origin {
		http.Error(w, "forbidden origin", http.StatusForbidden)
		return nil, false
	}
	if media, _, err := mime.ParseMediaType(r.Header.Get("Content-Type")); err != nil || media != "application/json" {
		http.Error(w, "expected JSON", http.StatusUnsupportedMediaType)
		return nil, false
	}
	body, err := io.ReadAll(http.MaxBytesReader(w, r.Body, bodyBytes))
	if err != nil {
		http.Error(w, "request too large", http.StatusRequestEntityTooLarge)
		return nil, false
	}
	return body, true
}

func reply(w http.ResponseWriter, status int, value any) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	json.NewEncoder(w).Encode(value)
}

func refuse(w http.ResponseWriter, status int, message string) {
	reply(w, status, map[string]string{"error": message})
}

func (g *Gate) serveHandoff(w http.ResponseWriter, r *http.Request, handoff, rest string) {
	g.mu.Lock()
	_, open := g.handoffs[handoff]
	g.mu.Unlock()
	if !open {
		http.NotFound(w, r)
		return
	}
	switch rest {
	case "":
		g.asset(w, r, "assert.html")
	case "passkey.js", "passkey.css":
		g.asset(w, r, rest)
	case "options":
		g.serveOptions(w, r, handoff)
	case "assert":
		g.serveAssert(w, r, handoff)
	case "release":
		g.serveRelease(w, r, handoff)
	case "devices":
		if !g.holds(r, handoff) {
			http.NotFound(w, r)
			return
		}
		g.asset(w, r, "devices.html")
	case "devices/list":
		g.serveDeviceList(w, r, handoff)
	case "devices/add":
		g.serveDeviceAdd(w, r, handoff)
	case "devices/remove":
		g.serveDeviceRemove(w, r, handoff)
	case "devices/pending":
		g.servePending(w, r, handoff)
	case "devices/confirm":
		g.serveConfirm(w, r, handoff)
	default:
		http.NotFound(w, r)
	}
}

func (g *Gate) holds(r *http.Request, handoff string) bool {
	_, err := g.Viewer(r, handoff)
	return err == nil
}

func (g *Gate) serveOptions(w http.ResponseWriter, r *http.Request, handoff string) {
	body, ok := g.posted(w, r)
	if !ok {
		return
	}
	var request struct {
		Purpose Purpose `json:"purpose"`
	}
	if json.Unmarshal(body, &request) != nil {
		refuse(w, http.StatusBadRequest, "malformed request")
		return
	}
	switch request.Purpose {
	case ToView:
	case ToAdd, ToRemove:
		if !g.holds(r, handoff) {
			refuse(w, http.StatusForbidden, "this device does not hold the view")
			return
		}
	default:
		refuse(w, http.StatusBadRequest, "unknown purpose")
		return
	}
	assertion, session, err := g.web.BeginDiscoverableLogin(webauthn.WithUserVerification(protocol.VerificationRequired))
	if err != nil {
		refuse(w, http.StatusInternalServerError, "could not start the passkey request")
		return
	}
	session.Expires = time.Time{}
	g.mu.Lock()
	g.sweep()
	if len(g.challenges) >= maxChallenges {
		g.mu.Unlock()
		refuse(w, http.StatusTooManyRequests, "too many passkey requests are open")
		return
	}
	g.challenges[session.Challenge] = &pendingChallenge{
		handoff: handoff,
		purpose: request.Purpose,
		session: *session,
		expires: g.cfg.Now().Add(challengeLifetime),
	}
	g.mu.Unlock()
	reply(w, http.StatusOK, assertion)
}

func (g *Gate) verify(body []byte, handoff string, purpose Purpose) (*webauthn.Credential, error) {
	parsed, err := protocol.ParseCredentialRequestResponseBytes(body)
	if err != nil {
		return nil, err
	}
	g.mu.Lock()
	pending := g.challenges[parsed.Response.CollectedClientData.Challenge]
	delete(g.challenges, parsed.Response.CollectedClientData.Challenge)
	g.mu.Unlock()
	if pending == nil || pending.handoff != handoff || pending.purpose != purpose || !g.cfg.Now().Before(pending.expires) {
		return nil, errStale
	}
	record, err := g.cfg.Store.Load()
	if err != nil {
		return nil, err
	}
	credential, err := g.web.ValidateDiscoverableLogin(func(rawID, userHandle []byte) (webauthn.User, error) {
		if len(record.UserHandle) == 0 || !bytes.Equal(userHandle, record.UserHandle) {
			return nil, ErrUnknownCredential
		}
		return installation{record}, nil
	}, pending.session, parsed)
	if err != nil {
		return nil, err
	}
	if credential.Authenticator.CloneWarning {
		return nil, errors.New("the passkey's sign count went backwards")
	}
	if err := g.cfg.Store.used(credential); err != nil {
		return nil, err
	}
	return credential, nil
}

func (g *Gate) serveAssert(w http.ResponseWriter, r *http.Request, handoff string) {
	body, ok := g.posted(w, r)
	if !ok {
		return
	}
	credential, err := g.verify(body, handoff, ToView)
	if err != nil {
		refuse(w, http.StatusForbidden, "the passkey was not accepted")
		return
	}
	peer := claim.PeerFrom(r.Context())
	cookie := newToken()
	g.mu.Lock()
	state := g.handoffs[handoff]
	if state == nil {
		g.mu.Unlock()
		http.NotFound(w, r)
		return
	}
	if state.holder != nil && state.holder.viewer.Node != peer.Node.StableID {
		g.mu.Unlock()
		refuse(w, http.StatusConflict, errHeld.Error())
		return
	}
	replaced := state.holder != nil
	viewer := claim.Viewer{Node: peer.Node.StableID}
	for _, prefix := range peer.Node.Addresses {
		viewer.Addresses = append(viewer.Addresses, prefix.Addr())
	}
	state.holder = &holder{cookie: digest(cookie), viewer: viewer, credential: credential.ID}
	g.mu.Unlock()
	if replaced {
		g.revoke(handoff)
	}
	http.SetCookie(w, &http.Cookie{
		Name:     cookieName,
		Value:    cookie,
		Path:     "/h/" + handoff + "/",
		Secure:   true,
		HttpOnly: true,
		SameSite: http.SameSiteStrictMode,
	})
	reply(w, http.StatusOK, map[string]bool{"claimed": true})
}

func (g *Gate) serveRelease(w http.ResponseWriter, r *http.Request, handoff string) {
	if _, ok := g.posted(w, r); !ok {
		return
	}
	g.mu.Lock()
	held := g.holderOf(r, handoff)
	if held != nil {
		g.handoffs[handoff].holder = nil
	}
	g.mu.Unlock()
	if held == nil {
		refuse(w, http.StatusForbidden, "this device does not hold the view")
		return
	}
	g.revoke(handoff)
	http.SetCookie(w, &http.Cookie{
		Name:     cookieName,
		Path:     "/h/" + handoff + "/",
		MaxAge:   -1,
		Secure:   true,
		HttpOnly: true,
		SameSite: http.SameSiteStrictMode,
	})
	reply(w, http.StatusOK, map[string]bool{"released": true})
}

type listedDevice struct {
	ID       protocol.URLEncodedBase64 `json:"id"`
	Label    string                    `json:"label"`
	Provider string                    `json:"provider"`
	Added    time.Time                 `json:"added"`
	Current  bool                      `json:"current"`
}

func (g *Gate) serveDeviceList(w http.ResponseWriter, r *http.Request, handoff string) {
	if r.Method != http.MethodGet {
		http.Error(w, "method not allowed", http.StatusMethodNotAllowed)
		return
	}
	g.mu.Lock()
	held := g.holderOf(r, handoff)
	g.mu.Unlock()
	if held == nil {
		refuse(w, http.StatusForbidden, "this device does not hold the view")
		return
	}
	record, err := g.cfg.Store.Load()
	if err != nil {
		refuse(w, http.StatusInternalServerError, "the passkey store is unreadable")
		return
	}
	devices := []listedDevice{}
	for _, entry := range record.Credentials {
		devices = append(devices, listedDevice{
			ID:       entry.ID,
			Label:    entry.Label,
			Provider: entry.Provider(),
			Added:    entry.Added,
			Current:  bytes.Equal(entry.ID, held.credential),
		})
	}
	reply(w, http.StatusOK, map[string]any{"devices": devices})
}

func (g *Gate) freshAssertion(w http.ResponseWriter, r *http.Request, handoff string, purpose Purpose, credential json.RawMessage) (*holder, *webauthn.Credential, bool) {
	g.mu.Lock()
	held := g.holderOf(r, handoff)
	g.mu.Unlock()
	if held == nil {
		refuse(w, http.StatusForbidden, "this device does not hold the view")
		return nil, nil, false
	}
	verified, err := g.verify(credential, handoff, purpose)
	if err != nil {
		refuse(w, http.StatusForbidden, "the passkey was not accepted")
		return nil, nil, false
	}
	return held, verified, true
}

func (g *Gate) serveDeviceAdd(w http.ResponseWriter, r *http.Request, handoff string) {
	body, ok := g.posted(w, r)
	if !ok {
		return
	}
	held, _, ok := g.freshAssertion(w, r, handoff, ToAdd, body)
	if !ok {
		return
	}
	token := newToken()
	g.mu.Lock()
	g.sweep()
	if len(g.registrations) >= maxRegistrations {
		g.mu.Unlock()
		refuse(w, http.StatusTooManyRequests, "too many registration links are open")
		return
	}
	for key, reg := range g.registrations {
		if reg.kind == addKind && reg.handoff == handoff {
			g.dropRegistration(key)
		}
	}
	code := newCode(AddCode)
	for g.addCodes[code] != [32]byte{} {
		code = newCode(AddCode)
	}
	key := digest(token)
	expires := g.cfg.Now().Add(LinkLifetime)
	g.registrations[key] = &registration{
		kind:      addKind,
		handoff:   handoff,
		confirmer: held,
		addCode:   code,
		expires:   expires,
		state:     Waiting,
	}
	g.addCodes[code] = key
	g.wrongCodes = 0
	g.mu.Unlock()
	link := g.cfg.Origin + "/register/" + token
	matrix, err := qrRows(link)
	if err != nil {
		refuse(w, http.StatusInternalServerError, "could not draw the QR code")
		return
	}
	reply(w, http.StatusOK, map[string]any{
		"link":    link,
		"code":    code,
		"entry":   g.cfg.Origin + "/add",
		"expires": expires,
		"qr":      matrix,
	})
}

func (g *Gate) serveDeviceRemove(w http.ResponseWriter, r *http.Request, handoff string) {
	body, ok := g.posted(w, r)
	if !ok {
		return
	}
	var request struct {
		ID         protocol.URLEncodedBase64 `json:"id"`
		Credential json.RawMessage           `json:"credential"`
	}
	if json.Unmarshal(body, &request) != nil || len(request.ID) == 0 {
		refuse(w, http.StatusBadRequest, "malformed request")
		return
	}
	_, verified, ok := g.freshAssertion(w, r, handoff, ToRemove, request.Credential)
	if !ok {
		return
	}
	if bytes.Equal(verified.ID, request.ID) {
		refuse(w, http.StatusBadRequest, "remove this device's own passkey from setup or another device")
		return
	}
	if err := g.cfg.Store.Remove(request.ID); err != nil {
		refuse(w, http.StatusNotFound, "no registered passkey has this ID")
		return
	}
	if record, err := g.cfg.Store.Load(); err == nil {
		g.mu.Lock()
		g.dropRemoved(record)
		g.mu.Unlock()
	}
	reply(w, http.StatusOK, map[string]bool{"removed": true})
}

func (g *Gate) addFor(r *http.Request, handoff string) ([32]byte, *registration) {
	held := g.holderOf(r, handoff)
	if held == nil {
		return [32]byte{}, nil
	}
	for key, reg := range g.registrations {
		if reg.kind == addKind && reg.handoff == handoff && reg.confirmer == held {
			return key, reg
		}
	}
	return [32]byte{}, nil
}

func (g *Gate) servePending(w http.ResponseWriter, r *http.Request, handoff string) {
	if r.Method != http.MethodGet {
		http.Error(w, "method not allowed", http.StatusMethodNotAllowed)
		return
	}
	g.mu.Lock()
	g.sweep()
	_, reg := g.addFor(r, handoff)
	var state State
	var code string
	if reg != nil {
		state = reg.state
		if reg.state == Submitted {
			code = reg.code
		}
	}
	g.mu.Unlock()
	if reg == nil {
		refuse(w, http.StatusNotFound, "no device is being added")
		return
	}
	reply(w, http.StatusOK, map[string]string{"state": string(state), "code": code})
}

func (g *Gate) serveConfirm(w http.ResponseWriter, r *http.Request, handoff string) {
	body, ok := g.posted(w, r)
	if !ok {
		return
	}
	var request struct {
		Accept bool `json:"accept"`
	}
	if json.Unmarshal(body, &request) != nil {
		refuse(w, http.StatusBadRequest, "malformed request")
		return
	}
	g.mu.Lock()
	key, reg := g.addFor(r, handoff)
	label := ""
	if reg != nil {
		label = reg.label
	}
	g.mu.Unlock()
	if reg == nil {
		refuse(w, http.StatusNotFound, "no device is being added")
		return
	}
	if err := g.settle(key, request.Accept, label); err != nil {
		refuse(w, http.StatusConflict, "nothing is waiting for confirmation")
		return
	}
	reply(w, http.StatusOK, map[string]bool{"stored": request.Accept})
}

func (g *Gate) serveAdd(w http.ResponseWriter, r *http.Request) {
	if r.Method == http.MethodGet {
		g.asset(w, r, "add.html")
		return
	}
	body, ok := g.posted(w, r)
	if !ok {
		return
	}
	var request struct {
		Code string `json:"code"`
	}
	if json.Unmarshal(body, &request) != nil {
		refuse(w, http.StatusBadRequest, "malformed request")
		return
	}
	g.mu.Lock()
	defer g.mu.Unlock()
	g.sweep()
	key, found := g.addCodes[normalCode(request.Code)]
	if !found {
		g.wrongCodes++
		if g.wrongCodes >= maxWrongAddCodes {
			for _, key := range g.addCodes {
				g.dropRegistration(key)
			}
			g.wrongCodes = 0
		}
		refuse(w, http.StatusNotFound, "this code is wrong, expired or already used")
		return
	}
	reg := g.registrations[key]
	delete(g.addCodes, reg.addCode)
	reg.addCode = ""
	token := newToken()
	delete(g.registrations, key)
	g.registrations[digest(token)] = reg
	reply(w, http.StatusOK, map[string]string{"link": "/register/" + token})
}

func (g *Gate) live(token string) ([32]byte, *registration) {
	key := digest(token)
	reg := g.registrations[key]
	if reg == nil || !g.cfg.Now().Before(reg.expires) {
		return key, nil
	}
	return key, reg
}

func (g *Gate) serveRegistration(w http.ResponseWriter, r *http.Request, token, action string) {
	g.mu.Lock()
	g.sweep()
	key, reg := g.live(token)
	usable := reg != nil && !reg.used
	g.mu.Unlock()
	switch action {
	case "":
		if !usable {
			http.Error(w, "This link has expired or was already used.", http.StatusNotFound)
			return
		}
		g.asset(w, r, "register.html")
	case "options":
		if _, ok := g.posted(w, r); !ok {
			return
		}
		if !usable {
			refuse(w, http.StatusNotFound, "this link has expired or was already used")
			return
		}
		g.serveCreationOptions(w, key)
	case "credential":
		body, ok := g.posted(w, r)
		if !ok {
			return
		}
		g.serveCredential(w, r, key, body)
	case "state":
		if r.Method != http.MethodGet {
			http.Error(w, "method not allowed", http.StatusMethodNotAllowed)
			return
		}
		if reg == nil {
			refuse(w, http.StatusNotFound, "this link has expired")
			return
		}
		g.mu.Lock()
		state := reg.state
		g.mu.Unlock()
		reply(w, http.StatusOK, map[string]string{"state": string(state)})
	default:
		http.NotFound(w, r)
	}
}

var credentialParameters = []protocol.CredentialParameter{
	{Type: protocol.PublicKeyCredentialType, Algorithm: webauthncose.AlgES256},
	{Type: protocol.PublicKeyCredentialType, Algorithm: webauthncose.AlgRS256},
}

func (g *Gate) serveCreationOptions(w http.ResponseWriter, key [32]byte) {
	handle, err := g.cfg.Store.Handle()
	if err != nil {
		refuse(w, http.StatusInternalServerError, "the passkey store is unreadable")
		return
	}
	record, err := g.cfg.Store.Load()
	if err != nil {
		refuse(w, http.StatusInternalServerError, "the passkey store is unreadable")
		return
	}
	record.UserHandle = handle
	user := installation{record}
	exclusions := make([]protocol.CredentialDescriptor, 0, len(record.Credentials))
	for _, entry := range record.Credentials {
		exclusions = append(exclusions, protocol.CredentialDescriptor{Type: protocol.PublicKeyCredentialType, CredentialID: entry.ID})
	}
	creation, session, err := g.web.BeginRegistration(user,
		webauthn.WithAuthenticatorSelection(protocol.AuthenticatorSelection{
			ResidentKey:      protocol.ResidentKeyRequirementRequired,
			UserVerification: protocol.VerificationRequired,
		}),
		webauthn.WithConveyancePreference(protocol.PreferNoAttestation),
		webauthn.WithCredentialParameters(credentialParameters),
		webauthn.WithExclusions(exclusions),
	)
	if err != nil {
		refuse(w, http.StatusInternalServerError, "could not start the registration")
		return
	}
	session.Expires = time.Time{}
	g.mu.Lock()
	reg := g.registrations[key]
	if reg == nil || reg.used {
		g.mu.Unlock()
		refuse(w, http.StatusNotFound, "this link has expired or was already used")
		return
	}
	reg.session = session
	g.mu.Unlock()
	reply(w, http.StatusOK, creation)
}

func (g *Gate) serveCredential(w http.ResponseWriter, r *http.Request, key [32]byte, body []byte) {
	g.mu.Lock()
	reg := g.registrations[key]
	if reg == nil || reg.used || reg.session == nil || !g.cfg.Now().Before(reg.expires) {
		g.mu.Unlock()
		refuse(w, http.StatusNotFound, "this link has expired or was already used")
		return
	}
	reg.used = true
	session := *reg.session
	g.mu.Unlock()
	parsed, err := protocol.ParseCredentialCreationResponseBytes(body)
	var credential *webauthn.Credential
	if err == nil {
		var record Record
		if record, err = g.cfg.Store.Load(); err == nil {
			record.UserHandle = session.UserID
			credential, err = g.web.CreateCredential(installation{record}, session, parsed)
		}
	}
	g.mu.Lock()
	defer g.mu.Unlock()
	if err != nil {
		reg.state = Refused
		if reg.submitted != nil {
			close(reg.submitted)
			reg.submitted = nil
		}
		refuse(w, http.StatusForbidden, "the passkey was not accepted")
		return
	}
	reg.pending = credential
	reg.code = newCode(SetupCode)
	reg.state = Submitted
	provider := providerName(credential.Authenticator.AAGUID)
	device := deviceName(r.UserAgent())
	reg.label = provider + " on " + device
	if reg.submitted != nil {
		reg.submitted <- Submission{Code: reg.code, Provider: provider, Device: device, gate: g, key: key}
		close(reg.submitted)
		reg.submitted = nil
	}
	reply(w, http.StatusOK, map[string]string{"code": reg.code})
}

func deviceName(agent string) string {
	for _, known := range []struct{ marker, name string }{
		{"iPhone", "iPhone"},
		{"iPad", "iPad"},
		{"Android", "Android"},
		{"CrOS", "ChromeOS"},
		{"Macintosh", "Mac"},
		{"Windows", "Windows"},
		{"Linux", "Linux"},
	} {
		if strings.Contains(agent, known.marker) {
			return known.name
		}
	}
	return "a device"
}
