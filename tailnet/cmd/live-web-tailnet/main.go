package main

import (
	"context"
	"crypto/tls"
	"errors"
	"flag"
	"fmt"
	"io"
	"log"
	"net"
	"net/http"
	"net/netip"
	"os"
	"os/signal"
	"strings"
	"sync/atomic"
	"syscall"
	"time"

	"golang.org/x/term"
	"tailscale.com/envknob"
	"tailscale.com/feature/buildfeatures"
	"tailscale.com/ipn"
	"tailscale.com/logtail"
	"tailscale.com/tsnet"
	"tailscale.com/types/logger"

	"live-web/tailnet/internal/access"
	"live-web/tailnet/internal/passkey"
	"live-web/tailnet/internal/pipe"
	"live-web/tailnet/internal/reach"
	"live-web/tailnet/internal/rtc"
	"live-web/tailnet/internal/serve"
	"live-web/tailnet/internal/statedir"
)

const (
	defaultHostname = "view"
	defaultUDPPort  = 41700
	defaultPipeFD   = 3
	shutdownGrace   = 5 * time.Second
	signInPoll      = 500 * time.Millisecond
	signInTimeout   = time.Minute
)

var errListensOnTheHost = errors.New("this helper was built with Tailscale's peerAPI server or port mapper, which hold sockets on the host's interfaces; build it with -tags ts_omit_peerapiserver,ts_omit_portmapper")

func requireQuietBuild() error {
	if buildfeatures.HasPeerAPIServer || buildfeatures.HasPortMapper {
		return errListensOnTheHost
	}
	return nil
}

var errNeedsSignIn = errors.New("this node needs sign-in: run reach from your own terminal, where the sign-in link is shown only to you")

func signInState(backend string) (bool, error) {
	switch backend {
	case ipn.Running.String():
		return true, nil
	case ipn.NeedsLogin.String(), ipn.NeedsMachineAuth.String():
		return false, errNeedsSignIn
	}
	return false, nil
}

func awaitSignedIn(ctx context.Context, node *tsnet.Server) error {
	if err := node.Start(); err != nil {
		return err
	}
	client, err := node.LocalClient()
	if err != nil {
		return err
	}
	ctx, cancel := context.WithTimeout(ctx, signInTimeout)
	defer cancel()
	ticker := time.NewTicker(signInPoll)
	defer ticker.Stop()
	for {
		if status, err := client.StatusWithoutPeers(ctx); err == nil {
			if ready, err := signInState(status.BackendState); ready || err != nil {
				return err
			}
		}
		select {
		case <-ctx.Done():
			return fmt.Errorf("the node did not start: %w", ctx.Err())
		case <-ticker.C:
		}
	}
}

func main() {
	if len(os.Args) < 2 {
		usage()
	}
	if err := requireQuietBuild(); err != nil {
		log.Fatal(err)
	}
	var err error
	switch os.Args[1] {
	case "reach":
		flags := flag.NewFlagSet("reach", flag.ExitOnError)
		state := flags.String("state", "", "owner-only directory for the node's tsnet state")
		hostname := flags.String("hostname", defaultHostname, "the node's tailnet name")
		udpPort := flags.Int("udp-port", defaultUDPPort, "UDP port for WebRTC on the node's tailnet address")
		flags.Parse(os.Args[2:])
		err = runReach(*state, *hostname, uint16(*udpPort))
	case "serve":
		flags := flag.NewFlagSet("serve", flag.ExitOnError)
		state := flags.String("state", "", "owner-only directory for the node's tsnet state")
		hostname := flags.String("hostname", "", "the node's tailnet name; setup's choice when empty")
		udpPort := flags.Int("udp-port", defaultUDPPort, "UDP port for WebRTC on the node's tailnet address")
		pipeFD := flags.Int("pipe-fd", defaultPipeFD, "inherited descriptor carrying the broker's framed messages")
		flags.Parse(os.Args[2:])
		err = runServe(*state, *hostname, uint16(*udpPort), *pipeFD)
	case "setup":
		if err := runSetup(os.Args[2:]); err != nil {
			fmt.Fprintln(os.Stderr, "live-web-tailnet setup:", err)
			os.Exit(1)
		}
		return
	default:
		usage()
	}
	if err != nil {
		log.Fatal(err)
	}
}

func usage() {
	fmt.Fprintln(os.Stderr, "usage: live-web-tailnet reach -state DIR [-hostname NAME] [-udp-port PORT]")
	fmt.Fprintln(os.Stderr, "       live-web-tailnet serve -state DIR [-hostname NAME] [-udp-port PORT] [-pipe-fd FD]")
	fmt.Fprintln(os.Stderr, "       live-web-tailnet setup -state DIR")
	os.Exit(2)
}

func runServe(state, hostname string, udpPort uint16, pipeFD int) error {
	if state == "" {
		return errors.New("-state is required")
	}
	if pipeFD < 3 {
		return errors.New("-pipe-fd must name an inherited descriptor above standard error")
	}
	broker := os.NewFile(uintptr(pipeFD), "broker")
	if broker == nil {
		return errors.New("-pipe-fd is not an open descriptor")
	}
	defer broker.Close()
	dir, err := statedir.Prepare(state)
	if err != nil {
		return err
	}
	unlock, err := statedir.Lock(dir)
	if err != nil {
		return err
	}
	defer unlock()
	isolate()

	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()

	node := quietNode(dir, nodeName(dir, hostname))
	defer node.Close()
	return serveNode(ctx, node, dir, pipe.New(broker), servePolicy{UDPPort: udpPort, Logf: log.Printf})
}

type servePolicy struct {
	UDPPort     uint16
	Poll        time.Duration
	Certificate func(*tls.ClientHelloInfo) (*tls.Certificate, error)
	Logf        func(string, ...any)
}

func serveNode(ctx context.Context, node *tsnet.Server, dir string, broker *pipe.Conn, policy servePolicy) error {
	if policy.Poll <= 0 {
		policy.Poll = signInPoll
	}
	frames, closed := serve.Receive(broker)
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	go func() {
		select {
		case <-closed:
			cancel()
		case <-ctx.Done():
		}
	}()
	if err := node.Start(); err != nil {
		return err
	}
	client, err := node.LocalClient()
	if err != nil {
		return err
	}
	report, err := serve.AwaitNode(ctx, client, broker, policy.Poll)
	if ctx.Err() != nil {
		return nil
	}
	if err != nil || !report.Serves() {
		return err
	}
	status, err := client.StatusWithoutPeers(ctx)
	if err != nil {
		return err
	}
	host := serve.HostOf(status)
	store, err := passkey.OpenStore(dir, host)
	if err != nil {
		return err
	}
	gate, err := passkey.New(passkey.Config{Store: store, RPID: host, Origin: "https://" + host})
	if err != nil {
		return err
	}
	go gate.Watch(ctx)
	return serve.Run(ctx, serve.Config{
		Node:        node,
		Broker:      broker,
		Frames:      frames,
		Claims:      gate,
		Registered:  func() bool { return registered(store) },
		Certificate: policy.Certificate,
		UDPPort:     policy.UDPPort,
		Poll:        policy.Poll,
		Logf:        policy.Logf,
	})
}

func quietNode(dir, hostname string) *tsnet.Server {
	return &tsnet.Server{Dir: dir, Hostname: hostname, Logf: logger.Discard, UserLogf: logger.Discard}
}

func registered(store *passkey.Store) bool {
	record, err := store.Load()
	return err == nil && len(record.Credentials) > 0
}

var signInVariables = []string{
	"TS_AUTHKEY", "TS_AUTH_KEY", "TS_CLIENT_SECRET", "TS_CLIENT_ID",
	"TS_ID_TOKEN", "TS_AUDIENCE", "TS_CONTROL_URL", "TSNET_FORCE_LOGIN",
}

func isolate() {
	for _, name := range signInVariables {
		os.Unsetenv(name)
	}
	envknob.SetNoLogsNoSupport()
	logtail.Disable()
}

func nodeName(dir, flagged string) string {
	if flagged != "" {
		return flagged
	}
	if rpID, err := passkey.StoredRPID(dir); err == nil && rpID != "" {
		name, _, _ := strings.Cut(rpID, ".")
		return name
	}
	return defaultHostname
}

func runReach(state, hostname string, udpPort uint16) error {
	if state == "" {
		return errors.New("-state is required")
	}
	interactive := term.IsTerminal(int(os.Stdin.Fd())) && term.IsTerminal(int(os.Stdout.Fd()))
	userLogf := logger.Logf(log.Printf)
	if !interactive {
		userLogf = logger.Discard
	}
	dir, err := statedir.Prepare(state)
	if err != nil {
		return err
	}
	isolate()

	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()

	node := &tsnet.Server{
		Dir:      dir,
		Hostname: hostname,
		Logf:     logger.Discard,
		UserLogf: userLogf,
	}
	defer node.Close()
	if !interactive {
		if err := awaitSignedIn(ctx, node); err != nil {
			return err
		}
	}
	status, err := node.Up(ctx)
	if err != nil {
		return err
	}
	if !status.CurrentTailnet.MagicDNSEnabled || len(status.CertDomains) == 0 {
		return errors.New("the tailnet needs MagicDNS and HTTPS certificates turned on")
	}
	client, err := node.LocalClient()
	if err != nil {
		return err
	}
	var self atomic.Pointer[access.Node]
	current := access.NodeFromStatus(status.Self)
	self.Store(&current)
	go serve.WatchNode(ctx, client, &self, log.Printf)

	ip4, _ := node.TailscaleIPs()
	packets, err := node.ListenPacket("udp4", netip.AddrPortFrom(ip4, udpPort).String())
	if err != nil {
		return err
	}
	defer packets.Close()
	engine := rtc.NewEngine(packets, &rtc.Sources{}, rtc.Options{})
	defer engine.Close()

	listener, err := node.Listen("tcp", ":443")
	if err != nil {
		return err
	}
	gate := access.Gate(listener, func() access.Node { return *self.Load() }, client.WhoIs,
		func(verdict access.Verdict) { log.Printf("refused a connection: %v", verdict) })
	secure := tls.NewListener(gate, &tls.Config{GetCertificate: client.GetCertificate, MinVersion: tls.VersionTLS12})

	host := strings.TrimSuffix(status.Self.DNSName, ".")
	probe := reach.New(host, engine, serve.PathFinder(client), os.Stdout, log.Printf)
	defer probe.Close()
	server := &http.Server{
		Handler:           probe,
		ReadHeaderTimeout: 10 * time.Second,
		ErrorLog:          log.New(io.Discard, "", 0),
		ConnContext: func(ctx context.Context, conn net.Conn) context.Context {
			if tlsConn, ok := conn.(*tls.Conn); ok {
				if checked, ok := tlsConn.NetConn().(*access.Conn); ok {
					return reach.WithPeer(ctx, checked.Peer)
				}
			}
			return ctx
		},
	}
	served := make(chan error, 1)
	go func() { served <- server.Serve(secure) }()
	fmt.Printf("open https://%s/ on each device; results print here; Ctrl-C stops the node\n", host)
	select {
	case <-ctx.Done():
	case err := <-served:
		return err
	}
	shutdown, cancel := context.WithTimeout(context.Background(), shutdownGrace)
	defer cancel()
	return server.Shutdown(shutdown)
}
