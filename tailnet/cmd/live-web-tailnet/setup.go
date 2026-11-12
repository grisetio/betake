package main

import (
	"bufio"
	"context"
	"crypto/tls"
	"errors"
	"flag"
	"fmt"
	"io"
	"log"
	"net"
	"net/http"
	"os"
	"os/signal"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"syscall"
	"time"

	"golang.org/x/term"
	"tailscale.com/envknob"
	"tailscale.com/ipn/ipnstate"
	"tailscale.com/logtail"
	"tailscale.com/tsnet"

	"live-web/tailnet/internal/access"
	"live-web/tailnet/internal/claim"
	"live-web/tailnet/internal/passkey"
	"live-web/tailnet/internal/statedir"
)

const (
	sessionVariable = "LIVE_WEB_SESSION"
	expiryWarning   = 14 * 24 * time.Hour
	tsnetStateFile  = "tailscaled.state"
	signInMarker    = "go to: "
)

var (
	errNotInteractive = errors.New("setup runs only when a person types at a terminal: stdin and stdout must both be terminals")
	errHarnessSession = errors.New("setup refuses to run inside an agent session: " + sessionVariable + " is set")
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
	release, err := statedir.Lock(dir)
	if errors.Is(err, statedir.ErrHeld) {
		return passkeysOnly(tty, dir)
	}
	if err != nil {
		return err
	}
	defer release()
	envknob.SetNoLogsNoSupport()
	logtail.Disable()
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
	store, err := passkey.OpenStore(dir, host)
	if err != nil {
		return err
	}
	if previous, stale, err := store.Stale(); err == nil && stale {
		tty.say("Passkeys registered for %s no longer open anything; register this node's name again.", previous)
	}
	gate, err := passkey.New(passkey.Config{Store: store, RPID: host, Origin: "https://" + host})
	if err != nil {
		return err
	}
	serve, err := serveRegistration(node, gate, host)
	if err != nil {
		return err
	}
	defer serve()
	return menu(ctx, tty, store, gate)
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
	if rpID, err := passkey.StoredRPID(dir); err == nil && rpID != "" {
		current, _, _ = strings.Cut(rpID, ".")
	}
	_, err := os.Stat(filepath.Join(dir, tsnetStateFile))
	existing := err == nil
	tty.say("The node's name is published in Certificate Transparency logs once it has a certificate; a neutral name keeps live-web out of them.")
	name, err := tty.ask("Node name", current)
	if err != nil {
		return "", err
	}
	if existing && name != current {
		tty.say("Renaming the node makes every passkey registered for %q stop working.", current)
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

func serveRegistration(node *tsnet.Server, gate *passkey.Gate, host string) (func(), error) {
	client, err := node.LocalClient()
	if err != nil {
		return nil, err
	}
	self := func() access.Node {
		status, err := client.StatusWithoutPeers(context.Background())
		if err != nil {
			return access.Node{}
		}
		return access.NodeFromStatus(status.Self)
	}
	listener, err := node.Listen("tcp", ":443")
	if err != nil {
		return nil, err
	}
	gated := access.Gate(listener, self, client.WhoIs, func(access.Verdict) {})
	secure := tls.NewListener(gated, &tls.Config{GetCertificate: client.GetCertificate, MinVersion: tls.VersionTLS12})
	server := &http.Server{
		Handler:           registrationOnly(host, gate),
		ReadHeaderTimeout: 10 * time.Second,
		ErrorLog:          log.New(io.Discard, "", 0),
		ConnContext: func(ctx context.Context, conn net.Conn) context.Context {
			if tlsConn, ok := conn.(*tls.Conn); ok {
				if checked, ok := tlsConn.NetConn().(*access.Conn); ok {
					return claim.WithPeer(ctx, checked.Peer)
				}
			}
			return ctx
		},
	}
	go server.Serve(secure)
	return func() { server.Close() }, nil
}

func registrationOnly(host string, gate http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		header := w.Header()
		header.Set("Cache-Control", "no-store")
		header.Set("Referrer-Policy", "no-referrer")
		header.Set("Content-Security-Policy",
			"default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; "+
				"base-uri 'none'; form-action 'none'; frame-ancestors 'none'")
		header.Set("X-Content-Type-Options", "nosniff")
		header.Set("X-Frame-Options", "DENY")
		header.Set("Cross-Origin-Opener-Policy", "same-origin")
		header.Set("Cross-Origin-Resource-Policy", "same-origin")
		if r.Host != host {
			http.Error(w, "misdirected request", http.StatusMisdirectedRequest)
			return
		}
		if claim.PeerFrom(r.Context()) == nil {
			http.Error(w, "forbidden", http.StatusForbidden)
			return
		}
		if !strings.HasPrefix(r.URL.Path, "/register/") {
			http.NotFound(w, r)
			return
		}
		gate.ServeHTTP(w, r)
	})
}

func menu(ctx context.Context, tty terminal, store *passkey.Store, gate *passkey.Gate) error {
	for {
		tty.say("\n1. Register a browser\n2. List passkeys\n3. Remove a passkey\n4. Done")
		choice, err := tty.ask("Choose", "4")
		if err != nil {
			return err
		}
		switch choice {
		case "1":
			if err := register(ctx, tty, gate); err != nil {
				return err
			}
		case "2":
			if err := list(tty, store); err != nil {
				return err
			}
		case "3":
			if err := remove(tty, store); err != nil {
				return err
			}
		case "4":
			return nil
		}
	}
}

func register(ctx context.Context, tty terminal, gate *passkey.Gate) error {
	offer, err := gate.OfferSetup()
	if err != nil {
		return err
	}
	tty.say("Open this link in the browser to register, on any of your tailnet devices, this Mac included. It works once, until %s:\n\n  %s\n", offer.Expires.Format(time.Kitchen), offer.Link)
	var submission passkey.Submission
	select {
	case <-ctx.Done():
		return ctx.Err()
	case got, open := <-offer.Submitted:
		if !open {
			tty.say("The link expired or the passkey was refused; nothing was stored.")
			return nil
		}
		submission = got
	}
	return settle(tty, submission.Code, submission.Provider+" on "+submission.Device, submission.Confirm, submission.Refuse)
}

func settle(tty terminal, code, label string, confirm func(string) error, refuse func()) error {
	ok, err := tty.agree("Does the page show the code " + code + "?")
	if err != nil {
		refuse()
		return err
	}
	if !ok {
		refuse()
		tty.say("Nothing was stored.")
		return nil
	}
	chosen, err := tty.ask("Label for this passkey", label)
	if err != nil {
		refuse()
		return err
	}
	if err := confirm(chosen); err != nil {
		return err
	}
	tty.say("Stored %q.", chosen)
	return nil
}

func list(tty terminal, store *passkey.Store) error {
	record, err := store.Load()
	if err != nil {
		return err
	}
	if len(record.Credentials) == 0 {
		tty.say("No passkey is registered for %s.", record.RPID)
		return nil
	}
	for i, entry := range record.Credentials {
		tty.say("%d. %s (%s, added %s)", i+1, entry.Label, entry.Provider(), entry.Added.Format(time.DateOnly))
	}
	return nil
}

func remove(tty terminal, store *passkey.Store) error {
	if err := list(tty, store); err != nil {
		return err
	}
	record, err := store.Load()
	if err != nil || len(record.Credentials) == 0 {
		return err
	}
	answer, err := tty.ask("Number to remove", "")
	if err != nil {
		return err
	}
	index, err := strconv.Atoi(answer)
	if err != nil || index < 1 || index > len(record.Credentials) {
		tty.say("No passkey has that number.")
		return nil
	}
	entry := record.Credentials[index-1]
	if ok, err := tty.agree("Remove " + strconv.Quote(entry.Label) + "? It stops opening the view at once."); err != nil || !ok {
		return err
	}
	if err := store.Remove(entry.ID); err != nil {
		return err
	}
	tty.say("Removed %q.", entry.Label)
	return nil
}

func passkeysOnly(tty terminal, dir string) error {
	rpID, err := passkey.StoredRPID(dir)
	if err != nil {
		return err
	}
	tty.say("The broker is running this node, so registration waits until it stops. You can list and remove passkeys now.")
	if rpID == "" {
		tty.say("No passkey is registered yet.")
		return nil
	}
	store, err := passkey.OpenStore(dir, rpID)
	if err != nil {
		return err
	}
	for {
		tty.say("\n1. List passkeys\n2. Remove a passkey\n3. Done")
		choice, err := tty.ask("Choose", "3")
		if err != nil {
			return err
		}
		switch choice {
		case "1":
			err = list(tty, store)
		case "2":
			err = remove(tty, store)
		case "3":
			return nil
		}
		if err != nil {
			return err
		}
	}
}
