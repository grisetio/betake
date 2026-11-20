package main

import (
	"bufio"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"betake/tailnet/internal/statedir"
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
	if os.Getenv("BETAKE_TAILNET_SETUP_CHILD") == "1" {
		os.Args = []string{"betake-tailnet", "setup", "-state", os.Getenv("BETAKE_TAILNET_SETUP_STATE")}
		main()
		return
	}
	for _, session := range []string{"", "session-agent"} {
		state := filepath.Join(t.TempDir(), "tailnet")
		command := exec.Command(os.Args[0], "-test.run=^TestSetupSubcommandRefusesWhenPiped$")
		command.Env = append(os.Environ(), "BETAKE_TAILNET_SETUP_CHILD=1", "BETAKE_TAILNET_SETUP_STATE="+state, sessionVariable+"="+session)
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

func TestSetupRefusesWhileTheBrokersHelperHoldsTheNode(t *testing.T) {
	dir, err := statedir.Prepare(filepath.Join(t.TempDir(), "tailnet"))
	if err != nil {
		t.Fatal(err)
	}
	held, err := statedir.Lock(dir)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := lockForSetup(dir); !errors.Is(err, errNodeHeld) {
		t.Fatalf("lockForSetup = %v, want %v", err, errNodeHeld)
	}
	held()
	release, err := lockForSetup(dir)
	if err != nil {
		t.Fatal(err)
	}
	release()
}

func TestChooseNameOffersTheStoredName(t *testing.T) {
	dir, err := statedir.Prepare(filepath.Join(t.TempDir(), "tailnet"))
	if err != nil {
		t.Fatal(err)
	}
	ask := func(input string) string {
		t.Helper()
		var out strings.Builder
		name, err := chooseName(terminal{in: bufio.NewReader(strings.NewReader(input)), out: &out}, dir)
		if err != nil {
			t.Fatal(err)
		}
		return name
	}
	if name := ask("\n"); name != defaultHostname {
		t.Fatalf("name = %q", name)
	}
	if err := statedir.SetName(dir, "screen"); err != nil {
		t.Fatal(err)
	}
	if name := ask("\n"); name != "screen" {
		t.Fatalf("name = %q", name)
	}
	if name := ask("lamp\n"); name != "lamp" {
		t.Fatalf("name = %q", name)
	}
	if name := nodeName(dir, ""); name != "screen" {
		t.Fatalf("nodeName = %q", name)
	}
	if name := nodeName(dir, "flagged"); name != "flagged" {
		t.Fatalf("nodeName = %q", name)
	}
}

func TestChooseNameOffersANeutralNameByDefault(t *testing.T) {
	dir, err := statedir.Prepare(filepath.Join(t.TempDir(), "tailnet"))
	if err != nil {
		t.Fatal(err)
	}
	var out strings.Builder
	name, err := chooseName(terminal{in: bufio.NewReader(strings.NewReader("\n")), out: &out}, dir)
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(out.String(), "Node name ["+name+"]: ") {
		t.Fatalf("offered %q, took %q", out.String(), name)
	}
	revealing := []string{"betake"}
	if host, err := os.Hostname(); err == nil && host != "" {
		revealing = append(revealing, strings.ToLower(strings.SplitN(host, ".", 2)[0]))
	}
	if user := os.Getenv("USER"); user != "" {
		revealing = append(revealing, strings.ToLower(user))
	}
	for _, word := range revealing {
		if strings.Contains(strings.ToLower(name), word) {
			t.Fatalf("the offered name %q contains %q", name, word)
		}
	}
}
