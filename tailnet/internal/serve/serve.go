package serve

import (
	"context"
	"crypto/tls"
	"errors"
	"io"
	"log"
	"net"
	"net/http"
	"net/netip"
	"sync/atomic"
	"time"

	"tailscale.com/client/local"
	"tailscale.com/client/tailscale/apitype"
	"tailscale.com/tsnet"

	"live-web/tailnet/internal/access"
	"live-web/tailnet/internal/claim"
	"live-web/tailnet/internal/pipe"
	"live-web/tailnet/internal/reach"
	"live-web/tailnet/internal/rtc"
	"live-web/tailnet/internal/view"
)

const (
	statusInterval    = 30 * time.Second
	shutdownGrace     = 5 * time.Second
	readHeaderTimeout = 10 * time.Second
)

type Config struct {
	Node        *tsnet.Server
	Broker      *pipe.Conn
	Frames      <-chan pipe.Frame
	Claims      claim.Claims
	Registered  func() bool
	Certificate func(*tls.ClientHelloInfo) (*tls.Certificate, error)
	UDPPort     uint16
	Sources     *rtc.Sources
	Poll        time.Duration
	Logf        func(string, ...any)
}

func Run(ctx context.Context, config Config) error {
	if config.Claims == nil {
		return errors.New("serving needs a claim source")
	}
	if config.Broker == nil || config.Frames == nil {
		return errors.New("serving needs the broker's pipe")
	}
	if config.Registered == nil {
		config.Registered = func() bool { return false }
	}
	if config.Poll <= 0 {
		config.Poll = statusInterval
	}
	if config.Logf == nil {
		config.Logf = func(string, ...any) {}
	}
	if config.Sources == nil {
		config.Sources = &rtc.Sources{}
	}
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	client, err := config.Node.LocalClient()
	if err != nil {
		return err
	}
	status, err := client.StatusWithoutPeers(ctx)
	if err != nil {
		return err
	}
	report := NodeOf(status, config.Registered())
	if err := config.Broker.Send(report); err != nil {
		return err
	}
	if !report.Serves() {
		return nil
	}
	host := HostOf(status)
	if host == "" {
		return errors.New("the node has no tailnet name")
	}
	if config.Certificate == nil {
		config.Certificate = client.GetCertificate
	}
	var self atomic.Pointer[access.Node]
	current := access.NodeFromStatus(status.Self)
	self.Store(&current)
	stopped := make(chan struct{})
	go func() {
		defer close(stopped)
		watchServing(ctx, client, &self, report, config)
	}()

	ip4, _ := config.Node.TailscaleIPs()
	if !ip4.IsValid() {
		return errors.New("the node has no tailnet IPv4 address")
	}
	packets, err := config.Node.ListenPacket("udp4", netip.AddrPortFrom(ip4, config.UDPPort).String())
	if err != nil {
		return err
	}
	defer packets.Close()
	engine := rtc.NewEngine(packets, config.Sources, rtc.Options{})
	defer engine.Close()

	listener, err := config.Node.Listen("tcp", ":443")
	if err != nil {
		return err
	}
	gate := access.Gate(listener, func() access.Node { return *self.Load() }, client.WhoIs,
		func(verdict access.Verdict) { config.Logf("refused a connection: %v", verdict) })
	secure := tls.NewListener(gate, &tls.Config{GetCertificate: config.Certificate, MinVersion: tls.VersionTLS12})

	views := view.New(view.Config{
		Host: host, Engine: engine, Claims: config.Claims, Broker: config.Broker,
		Path: PathFinder(client), Logf: config.Logf,
	})
	go views.Watch(ctx)
	server := &http.Server{
		Handler:           views,
		ReadHeaderTimeout: readHeaderTimeout,
		ErrorLog:          log.New(io.Discard, "", 0),
		ConnContext:       peerContext,
	}
	served := make(chan error, 1)
	go func() { served <- server.Serve(secure) }()
	defer func() {
		views.Close()
		shutdown, stop := context.WithTimeout(context.Background(), shutdownGrace)
		defer stop()
		server.Shutdown(shutdown)
	}()
	if err := config.Broker.Send(view.Ready{Type: "ready", Host: host}); err != nil {
		return err
	}
	for {
		select {
		case <-ctx.Done():
			return nil
		case <-stopped:
			return nil
		case err := <-served:
			return err
		case frame, open := <-config.Frames:
			if !open {
				return nil
			}
			if err := views.Handle(frame); err != nil {
				config.Broker.Send(view.Refused{Type: "refused", Detail: err.Error()})
			}
		}
	}
}

func watchServing(ctx context.Context, client StatusSource, self *atomic.Pointer[access.Node], last Node, config Config) {
	ticker := time.NewTicker(config.Poll)
	defer ticker.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
		}
		status, err := client.StatusWithoutPeers(ctx)
		if err != nil {
			continue
		}
		report := NodeOf(status, config.Registered())
		if status.Self != nil {
			next := access.NodeFromStatus(status.Self)
			self.Store(&next)
		}
		if !report.Same(last) {
			if err := config.Broker.Send(report); err != nil {
				return
			}
			last = report
		}
		if report.Final() {
			if report.Tagged {
				config.Logf("this node is now tagged; it stops serving")
			}
			return
		}
	}
}

func peerContext(ctx context.Context, conn net.Conn) context.Context {
	if tlsConn, ok := conn.(*tls.Conn); ok {
		if checked, ok := tlsConn.NetConn().(*access.Conn); ok {
			return claim.WithPeer(ctx, checked.Peer)
		}
	}
	return ctx
}

func WatchNode(ctx context.Context, client *local.Client, self *atomic.Pointer[access.Node], logf func(string, ...any)) {
	ticker := time.NewTicker(statusInterval)
	defer ticker.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
		}
		status, err := client.StatusWithoutPeers(ctx)
		if err != nil || status.Self == nil {
			continue
		}
		next := access.NodeFromStatus(status.Self)
		if next.Tagged && !self.Load().Tagged {
			logf("this node is now tagged; refusing every connection")
		}
		self.Store(&next)
	}
}

func PathFinder(client *local.Client) func(context.Context, *apitype.WhoIsResponse) reach.Path {
	return func(ctx context.Context, peer *apitype.WhoIsResponse) reach.Path {
		status, err := client.Status(ctx)
		if err != nil {
			return reach.Path{Kind: "unknown"}
		}
		return reach.PathOf(status.Peer[peer.Node.Key])
	}
}
