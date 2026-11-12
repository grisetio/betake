package main

import (
	"bufio"
	"errors"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"tailscale.com/client/tailscale/apitype"
	"tailscale.com/tailcfg"

	"live-web/tailnet/internal/claim"
	"live-web/tailnet/internal/passkey"
)

func TestSetupRefusesWithoutTerminalsOrInsideAHarnessSession(t *testing.T) {
	none := func(string) string { return "" }
	harness := func(name string) string {
		if name == sessionVariable {
			return "session-agent"
		}
		return ""
	}
	cases := []struct {
		name          string
		stdin, stdout bool
		env           func(string) string
		want          error
	}{
		{"both terminals", true, true, none, nil},
		{"stdin is a pipe", false, true, none, errNotInteractive},
		{"stdout is a pipe", true, false, none, errNotInteractive},
		{"neither is a terminal", false, false, none, errNotInteractive},
		{"a harness session at a terminal", true, true, harness, errHarnessSession},
		{"a harness session without terminals", false, false, harness, errHarnessSession},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			if err := interactiveOnly(c.stdin, c.stdout, c.env); !errors.Is(err, c.want) {
				t.Fatalf("interactiveOnly = %v, want %v", err, c.want)
			}
		})
	}
}

func TestSetupSubcommandRefusesWhenPiped(t *testing.T) {
	if os.Getenv("LIVE_WEB_TAILNET_SETUP_CHILD") == "1" {
		os.Args = []string{"live-web-tailnet", "setup", "-state", os.Getenv("LIVE_WEB_TAILNET_SETUP_STATE")}
		main()
		return
	}
	for _, session := range []string{"", "session-agent"} {
		state := filepath.Join(t.TempDir(), "tailnet")
		command := exec.Command(os.Args[0], "-test.run=^TestSetupSubcommandRefusesWhenPiped$")
		command.Env = append(os.Environ(), "LIVE_WEB_TAILNET_SETUP_CHILD=1", "LIVE_WEB_TAILNET_SETUP_STATE="+state, sessionVariable+"="+session)
		output, err := command.CombinedOutput()
		var exit *exec.ExitError
		if !errors.As(err, &exit) || exit.ExitCode() != 1 {
			t.Fatalf("setup exited with %v: %s", err, output)
		}
		want := errNotInteractive.Error()
		if session != "" {
			want = errHarnessSession.Error()
		}
		if !strings.Contains(string(output), want) {
			t.Fatalf("output %q lacks %q", output, want)
		}
		if _, err := os.Stat(state); !errors.Is(err, os.ErrNotExist) {
			t.Fatalf("a refused setup touched the state: %v", err)
		}
	}
}

func TestExpiryNoticeWarnsFourteenDaysAhead(t *testing.T) {
	now := time.Date(2026, 11, 12, 9, 0, 0, 0, time.UTC)
	at := func(d time.Duration) *time.Time { expiry := now.Add(d); return &expiry }
	cases := []struct {
		expiry *time.Time
		want   string
	}{
		{nil, "Key expiry is off"},
		{at(15 * 24 * time.Hour), "The node key expires on 2026-11-27."},
		{at(14 * 24 * time.Hour), "Warning: the node key expires on 2026-11-26, in 14 days."},
		{at(-time.Hour), "The node key expired on 2026-11-12"},
	}
	for _, c := range cases {
		if got := expiryNotice(c.expiry, now); !strings.HasPrefix(got, c.want) {
			t.Fatalf("expiryNotice = %q, want prefix %q", got, c.want)
		}
	}
}

func TestSignInPrinterShowsOnlyTheLinkOnce(t *testing.T) {
	var out strings.Builder
	printer := signInPrinter(terminal{out: &out})
	printer("AuthLoop: state is %v; done", "Starting")
	printer("To start this tsnet server, restart with TS_AUTHKEY set, or go to: %s", "https://login.example/a/1")
	printer("To start this tsnet server, restart with TS_AUTHKEY set, or go to: %s", "https://login.example/a/1")
	if got := out.String(); got != "Sign in to Tailscale to own this node: https://login.example/a/1\n" {
		t.Fatalf("printed %q", got)
	}
}

func TestRegistrationOnlyServesRegistrationPathsToCheckedPeersOnTheNodeName(t *testing.T) {
	reached := false
	handler := registrationOnly("view.example.ts.net", http.HandlerFunc(func(http.ResponseWriter, *http.Request) { reached = true }))
	peer := &apitype.WhoIsResponse{Node: &tailcfg.Node{StableID: "nPhone"}, UserProfile: &tailcfg.UserProfile{}}
	cases := []struct {
		host, path string
		peer       *apitype.WhoIsResponse
		status     int
		reached    bool
	}{
		{"view.example.ts.net", "/register/token", peer, http.StatusOK, true},
		{"rebound.example", "/register/token", peer, http.StatusMisdirectedRequest, false},
		{"view.example.ts.net", "/register/token", nil, http.StatusForbidden, false},
		{"view.example.ts.net", "/h/handoff/", peer, http.StatusNotFound, false},
		{"view.example.ts.net", "/add", peer, http.StatusNotFound, false},
	}
	for _, c := range cases {
		reached = false
		request := httptest.NewRequest(http.MethodGet, "https://"+c.host+c.path, nil)
		if c.peer != nil {
			request = request.WithContext(claim.WithPeer(request.Context(), c.peer))
		}
		recorder := httptest.NewRecorder()
		handler.ServeHTTP(recorder, request)
		if recorder.Code != c.status || reached != c.reached {
			t.Fatalf("%s%s = %d reached %v", c.host, c.path, recorder.Code, reached)
		}
		if recorder.Header().Get("X-Frame-Options") != "DENY" || recorder.Header().Get("Cache-Control") != "no-store" {
			t.Fatalf("headers = %v", recorder.Header())
		}
	}
}

func TestSettleStoresOnlyOnYes(t *testing.T) {
	for _, c := range []struct {
		input  string
		stored string
	}{
		{"yes\n\n", "Bitwarden on iPhone"},
		{"y\nphone\n", "phone"},
		{"no\n", ""},
		{"\n", ""},
	} {
		stored, refused := "", false
		tty := terminal{in: bufio.NewReader(strings.NewReader(c.input)), out: &strings.Builder{}}
		err := settle(tty, "ABC234", "Bitwarden on iPhone", func(label string) error { stored = label; return nil }, func() { refused = true })
		if err != nil || stored != c.stored || refused == (c.stored != "") {
			t.Fatalf("input %q: stored %q refused %v err %v", c.input, stored, refused, err)
		}
	}
}

func TestRemoveTakesEffectInTheStore(t *testing.T) {
	dir, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	store, err := passkey.OpenStore(dir, "view.example.ts.net")
	if err != nil {
		t.Fatal(err)
	}
	for _, label := range []string{"phone", "laptop"} {
		if err := store.Add(passkey.Entry{ID: []byte(label), PublicKey: []byte{1}, Label: label}); err != nil {
			t.Fatal(err)
		}
	}
	var out strings.Builder
	tty := terminal{in: bufio.NewReader(strings.NewReader("1\nyes\n")), out: &out}
	if err := remove(tty, store); err != nil {
		t.Fatal(err)
	}
	record, _ := store.Load()
	if len(record.Credentials) != 1 || record.Credentials[0].Label != "laptop" {
		t.Fatalf("store = %+v\n%s", record.Credentials, out.String())
	}
}
