package main

import (
	"bufio"
	"context"
	"errors"
	"flag"
	"fmt"
	"io"
	"os"
	"os/signal"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"syscall"
	"time"

	"golang.org/x/term"
	"tailscale.com/ipn/ipnstate"
	"tailscale.com/tsnet"

	"betake/tailnet/internal/statedir"
)

const (
	sessionVariable = "BETAKE_SESSION"
	expiryWarning   = 14 * 24 * time.Hour
	tsnetStateFile  = "tailscaled.state"
	signInMarker    = "go to: "
)

var (
	errNotInteractive = errors.New("setup runs only when a person types at a terminal: stdin and stdout must both be terminals")
	errHarnessSession = errors.New("setup refuses to run inside an agent session: " + sessionVariable + " is set")
	errNodeHeld       = errors.New("the broker is running this node; stop the broker's tailnet node before renaming it or signing in again")
)

func interactiveOnly(stdin, stdout bool, getenv func(string) string) error {
	if getenv(sessionVariable) != "" {
		return errHarnessSession
	}
	if !stdin || !stdout {
		return errNotInteractive
	}
	return nil
}

type terminal struct {
	in  *bufio.Reader
	out io.Writer
}

func (t terminal) say(format string, args ...any) {
	fmt.Fprintf(t.out, format+"\n", args...)
}

func (t terminal) ask(prompt, fallback string) (string, error) {
	if fallback != "" {
		fmt.Fprintf(t.out, "%s [%s]: ", prompt, fallback)
	} else {
		fmt.Fprintf(t.out, "%s: ", prompt)
	}
	line, err := t.in.ReadString('\n')
	if err != nil && line == "" {
		return "", err
	}
	if answer := strings.TrimSpace(line); answer != "" {
		return answer, nil
	}
	return fallback, nil
}

func (t terminal) agree(prompt string) (bool, error) {
	answer, err := t.ask(prompt+" (yes/no)", "no")
	return strings.EqualFold(answer, "yes") || strings.EqualFold(answer, "y"), err
}

func runSetup(args []string) error {
	flags := flag.NewFlagSet("setup", flag.ContinueOnError)
	state := flags.String("state", "", "owner-only directory for the node's tsnet state")
	if err := flags.Parse(args); err != nil {
		return err
	}
	if err := interactiveOnly(term.IsTerminal(int(os.Stdin.Fd())), term.IsTerminal(int(os.Stdout.Fd())), os.Getenv); err != nil {
		return err
	}
	if *state == "" {
		return errors.New("-state is required")
	}
	tty := terminal{in: bufio.NewReader(os.Stdin), out: os.Stdout}
	dir, err := statedir.Prepare(*state)
	if err != nil {
		return err
	}
	release, err := lockForSetup(dir)
	if err != nil {
		return err
	}
	defer release()
	isolate()
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()

	hostname, err := chooseName(tty, dir)
	if err != nil {
		return err
	}
	node := &tsnet.Server{
		Dir:      dir,
		Hostname: hostname,
		Logf:     discard,
		UserLogf: signInPrinter(tty),
	}
	defer node.Close()
	tty.say("Starting the node %q. If it needs sign-in, a Tailscale link appears here; the login that opens it owns the node.", hostname)
	status, err := node.Up(ctx)
	if err != nil {
		return err
	}
	host, err := ready(ctx, tty, node, status)
	if err != nil {
		return err
	}
	name, _, _ := strings.Cut(host, ".")
	if err := statedir.SetName(dir, name); err != nil {
		return err
	}
	tty.say("Setup is done. Restart the broker so its handoffs open on the tailnet.")
	return nil
}

func lockForSetup(dir string) (func(), error) {
	release, err := statedir.Lock(dir)
	if errors.Is(err, statedir.ErrHeld) {
		return nil, errNodeHeld
	}
	return release, err
}

func discard(string, ...any) {}

func signInPrinter(tty terminal) func(string, ...any) {
	var shown sync.Map
	return func(format string, args ...any) {
		line := fmt.Sprintf(format, args...)
		_, link, found := strings.Cut(line, signInMarker)
		if !found {
			return
		}
		if _, seen := shown.LoadOrStore(link, true); !seen {
			tty.say("Sign in to Tailscale to own this node: %s", strings.TrimSpace(link))
		}
	}
}

func chooseName(tty terminal, dir string) (string, error) {
	current := defaultHostname
	if stored, err := statedir.Name(dir); err == nil && stored != "" {
		current = stored
	}
	_, err := os.Stat(filepath.Join(dir, tsnetStateFile))
	existing := err == nil
	tty.say("The node's name is published in Certificate Transparency logs once it has a certificate; a neutral name keeps betake out of them.")
	name, err := tty.ask("Node name", current)
	if err != nil {
		return "", err
	}
	if existing && name != current {
		tty.say("Renaming the node %q changes the host in every handoff link and publishes the new name with its certificate.", current)
		if ok, err := tty.agree("Rename it to " + strconv.Quote(name) + "?"); err != nil || !ok {
			return current, err
		}
	}
	return name, nil
}

func ready(ctx context.Context, tty terminal, node *tsnet.Server, status *ipnstate.Status) (string, error) {
	if status.Self == nil {
		return "", errors.New("the node reported no status for itself")
	}
	if status.Self.Tags != nil && status.Self.Tags.Len() > 0 {
		return "", errors.New("the node is tagged, so it no longer belongs to the login that signed it in; remove the tags in the admin console")
	}
	if !status.CurrentTailnet.MagicDNSEnabled {
		return "", errors.New("turn MagicDNS on in the tailnet's admin console, then run setup again")
	}
	if len(status.CertDomains) == 0 {
		return "", errors.New("turn HTTPS certificates on in the tailnet's admin console, then run setup again")
	}
	host := strings.TrimSuffix(status.Self.DNSName, ".")
	tty.say("MagicDNS and HTTPS certificates are on. The node is %s.", host)
	client, err := node.LocalClient()
	if err != nil {
		return "", err
	}
	tty.say("Obtaining the node's certificate…")
	if _, _, err := client.CertPair(ctx, host); err != nil {
		return "", fmt.Errorf("the node could not obtain its certificate: %w", err)
	}
	tty.say("%s", expiryNotice(status.Self.KeyExpiry, time.Now()))
	return host, nil
}

func expiryNotice(expiry *time.Time, now time.Time) string {
	if expiry == nil || expiry.IsZero() {
		return "Key expiry is off for this node."
	}
	left := expiry.Sub(now)
	switch {
	case left <= 0:
		return fmt.Sprintf("The node key expired on %s; sign in again or turn key expiry off in the admin console.", expiry.Format(time.DateOnly))
	case left <= expiryWarning:
		return fmt.Sprintf("Warning: the node key expires on %s, in %d days. Run setup again before then, or turn key expiry off for this node in the admin console.", expiry.Format(time.DateOnly), int(left.Hours()/24))
	}
	return fmt.Sprintf("The node key expires on %s.", expiry.Format(time.DateOnly))
}
