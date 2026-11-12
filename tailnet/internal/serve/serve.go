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
	"strings"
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
	Pipe        io.ReadWriter
	Claims      claim.Claims
	Certificate func(*tls.ClientHelloInfo) (*tls.Certificate, error)
	UDPPort     uint16
	Sources     *rtc.Sources
	Logf        func(string, ...any)
}

func Run(ctx context.Context, config Config) error {
	if config.Claims == nil {
		return errors.New("serving needs a claim source")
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
	if status.Self == nil || status.Self.DNSName == "" {
		return errors.New("the node has no tailnet name")
	}
	if config.Certificate == nil {
		config.Certificate = client.GetCertificate
	}
	host := strings.TrimSuffix(status.Self.DNSName, ".")
	var self atomic.Pointer[access.Node]
	current := access.NodeFromStatus(status.Self)
	self.Store(&current)
	go WatchNode(ctx, client, &self, config.Logf)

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

	broker := pipe.New(config.Pipe)
	views := view.New(view.Config{
		Host: host, Engine: engine, Claims: config.Claims, Broker: broker,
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
	if closer, ok := config.Pipe.(io.Closer); ok {
		go func() {
			<-ctx.Done()
			closer.Close()
		}()
	}
	if err := broker.Send(view.Ready{Type: "ready", Host: host}); err != nil {
		return err
	}
	frames := make(chan error, 1)
	go func() { frames <- handle(broker, views) }()
	select {
	case <-ctx.Done():
		return nil
	case err := <-served:
		return err
	case err := <-frames:
		if errors.Is(err, io.EOF) {
			return nil
		}
		return err
	}
}

func handle(broker *pipe.Conn, views *view.Server) error {
	for {
		frame, err := broker.Read()
		if err != nil {
			return err
		}
		if err := views.Handle(frame); err != nil {
			broker.Send(view.Refused{Type: "refused", Detail: err.Error()})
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
