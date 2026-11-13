//go:build viewbench

package main

import (
	"bufio"
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"crypto/x509/pkix"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"log"
	"math/big"
	"net"
	"net/http"
	"net/netip"
	"os"
	"os/signal"
	"path/filepath"
	"strings"
	"sync"
	"syscall"
	"time"

	"tailscale.com/client/tailscale/apitype"
	"tailscale.com/tailcfg"

	"betake/tailnet/internal/pipe"
	"betake/tailnet/internal/rtc"
	"betake/tailnet/internal/serve"
	"betake/tailnet/internal/shape"
	"betake/tailnet/internal/view"
)

const (
	controlDirEnv   = "VIEWBENCH_CONTROL_DIR"
	networkEnv      = "VIEWBENCH_NETWORK"
	hostEnv         = "VIEWBENCH_HOST"
	shapeTCPEnv     = "VIEWBENCH_SHAPE_TCP"
	defaultHost     = "view.viewbench.test"
	countsInterval  = 250 * time.Millisecond
	shutdownGrace   = 3 * time.Second
	readHeaderLimit = 10 * time.Second
)

func main() {
	if len(os.Args) < 2 {
		usage()
	}
	var err error
	switch os.Args[1] {
	case "serve":
		flags := flag.NewFlagSet("serve", flag.ExitOnError)
		flags.String("state", "", "ignored: the loopback helper keeps no node state")
		pipeFD := flags.Int("pipe-fd", 3, "inherited descriptor carrying the broker's framed messages")
		flags.Parse(os.Args[2:])
		err = runServe(*pipeFD)
	case "selfcheck":
		flags := flag.NewFlagSet("selfcheck", flag.ExitOnError)
		profiles := flags.String("profiles", "", "JSON file holding a list of network profiles")
		seconds := flags.Float64("seconds", 3, "seconds of saturating traffic per direction")
		flags.Parse(os.Args[2:])
		err = runSelfCheck(*profiles, *seconds)
	default:
		usage()
	}
	if err != nil {
		log.Fatal(err)
	}
}

func usage() {
	fmt.Fprintln(os.Stderr, "usage: viewbench-helper serve [-state DIR] [-pipe-fd FD]")
	fmt.Fprintln(os.Stderr, "       viewbench-helper selfcheck -profiles FILE [-seconds N]")
	os.Exit(2)
}

type serving struct {
	Host      string        `json:"host"`
	HTTPSPort int           `json:"https_port"`
	TLSPort   int           `json:"tls_port"`
	UDPPort   int           `json:"udp_port"`
	Network   shape.Profile `json:"network"`
	Signaling string        `json:"signaling"`
}

type countsLine struct {
	At    float64        `json:"t"`
	Down  shape.Counts   `json:"down"`
	Up    shape.Counts   `json:"up"`
	Media map[string]int `json:"media"`
}

func mediaKind(frame pipe.Frame) (string, bool) {
	var header struct {
		Type  string `json:"type"`
		Media struct {
			Type string `json:"type"`
			Key  bool   `json:"key"`
		} `json:"media"`
	}
	json.Unmarshal(frame.Header, &header)
	if header.Media.Type != "" {
		return header.Type + ":" + header.Media.Type, header.Media.Key
	}
	return header.Type, false
}

func writeOwnerOnly(path string, data []byte) error {
	temporary := path + ".tmp"
	if err := os.WriteFile(temporary, data, 0o600); err != nil {
		return err
	}
	return os.Rename(temporary, path)
}

func runServe(pipeFD int) error {
	control := os.Getenv(controlDirEnv)
	if control == "" {
		return errors.New(controlDirEnv + " is required")
	}
	var network shape.Profile
	if err := json.Unmarshal([]byte(os.Getenv(networkEnv)), &network); err != nil {
		return fmt.Errorf("%s: %w", networkEnv, err)
	}
	host := os.Getenv(hostEnv)
	if host == "" {
		host = defaultHost
	}
	logFile, err := os.OpenFile(filepath.Join(control, "helper.log"), os.O_CREATE|os.O_WRONLY|os.O_APPEND, 0o600)
	if err != nil {
		return err
	}
	defer logFile.Close()
	logger := log.New(logFile, "", log.LstdFlags|log.Lmicroseconds)

	file := os.NewFile(uintptr(pipeFD), "broker")
	if file == nil {
		return errors.New("-pipe-fd is not an open descriptor")
	}
	defer file.Close()
	broker := pipe.New(file)
	frames, closed := serve.Receive(broker)

	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()

	raw, err := net.ListenUDP("udp4", &net.UDPAddr{IP: net.IPv4(127, 0, 0, 1)})
	if err != nil {
		return err
	}
	shaped, err := shape.Wrap(raw, network)
	if err != nil {
		return err
	}
	defer shaped.Close()
	datagrams, err := os.OpenFile(filepath.Join(control, "datagrams.jsonl"), os.O_CREATE|os.O_WRONLY|os.O_TRUNC, 0o600)
	if err != nil {
		return err
	}
	defer datagrams.Close()
	trace := newDatagramTrace(datagrams)
	defer trace.flush()
	shaped.Trace(trace.observe)
	engine := rtc.NewEngine(shaped, &rtc.Sources{}, rtc.Options{IncludeLoopback: true})
	defer engine.Close()

	certificate, err := selfSigned(host)
	if err != nil {
		return err
	}
	listener, err := net.Listen("tcp4", "127.0.0.1:0")
	if err != nil {
		return err
	}
	front, err := net.Listen("tcp4", "127.0.0.1:0")
	if err != nil {
		return err
	}
	var up, down time.Duration
	if os.Getenv(shapeTCPEnv) == "1" {
		up, down = delayOf(network.Up.DelayMS), delayOf(network.Down.DelayMS)
	}
	relay := shape.NewDelayedRelay(front, listener.Addr().String(), up, down)
	defer relay.Close()
	secure := tls.NewListener(listener, &tls.Config{Certificates: []tls.Certificate{certificate}, MinVersion: tls.VersionTLS12, NextProtos: []string{"h2", "http/1.1"}})
	messages, err := os.OpenFile(filepath.Join(control, "broker-messages.jsonl"), os.O_CREATE|os.O_WRONLY|os.O_TRUNC, 0o600)
	if err != nil {
		return err
	}
	defer messages.Close()
	traced := &tracedBroker{next: broker, into: json.NewEncoder(messages)}
	views := view.New(view.Config{Host: host, Engine: engine, Broker: traced, Logf: logger.Printf})
	viewer := loopbackPeer()
	requests, err := os.OpenFile(filepath.Join(control, "requests.jsonl"), os.O_CREATE|os.O_WRONLY|os.O_TRUNC, 0o600)
	if err != nil {
		return err
	}
	defer requests.Close()
	server := &http.Server{
		Handler:           logRequests(views, requests),
		ReadHeaderTimeout: readHeaderLimit,
		ErrorLog:          log.New(io.Discard, "", 0),
		ConnContext:       func(ctx context.Context, _ net.Conn) context.Context { return view.WithPeer(ctx, viewer) },
	}
	controls, err := net.Listen("unix", filepath.Join(control, "control.sock"))
	if err != nil {
		return err
	}
	defer controls.Close()
	go answerControls(controls, shaped, relay)
	served := make(chan error, 1)
	go func() { served <- server.Serve(secure) }()
	defer func() {
		views.Close()
		shutdown, cancel := context.WithTimeout(context.Background(), shutdownGrace)
		defer cancel()
		server.Shutdown(shutdown)
	}()

	report, _ := json.Marshal(serving{
		Host:      host,
		HTTPSPort: front.Addr().(*net.TCPAddr).Port,
		TLSPort:   listener.Addr().(*net.TCPAddr).Port,
		UDPPort:   raw.LocalAddr().(*net.UDPAddr).Port,
		Network:   network,
		Signaling: signalling(up, down),
	})
	if err := writeOwnerOnly(filepath.Join(control, "serving.json"), report); err != nil {
		return err
	}
	countsPath := filepath.Join(control, "shaper.jsonl")
	counts, err := os.OpenFile(countsPath, os.O_CREATE|os.O_WRONLY|os.O_TRUNC, 0o600)
	if err != nil {
		return err
	}
	defer counts.Close()
	encoder := json.NewEncoder(counts)
	ticker := time.NewTicker(countsInterval)
	defer ticker.Stop()
	received := map[string]int{}
	record := func() {
		down, up := shaped.Counts()
		encoder.Encode(countsLine{At: float64(time.Now().UnixMicro()) / 1000, Down: down, Up: up, Media: received})
		trace.flush()
	}
	defer record()

	if err := broker.Send(serve.Node{Type: "node", State: serve.NodeRunning}); err != nil {
		return err
	}
	if err := broker.Send(view.Ready{Type: "ready", Host: host}); err != nil {
		return err
	}
	logger.Printf("serving %s on 127.0.0.1 with network %q", host, network.Name)
	for {
		select {
		case <-ctx.Done():
			return nil
		case <-closed:
			return nil
		case err := <-served:
			return err
		case <-ticker.C:
			record()
		case frame, open := <-frames:
			if !open {
				return nil
			}
			kind, key := mediaKind(frame)
			received[kind]++
			received[kind+":bytes"] += len(frame.Payload)
			if key {
				received[kind+":key"]++
				received[kind+":key_bytes"] += len(frame.Payload)
			}
			if err := views.Handle(frame); err != nil {
				broker.Send(view.Refused{Type: "refused", Detail: err.Error()})
			}
		}
	}
}

func delayOf(milliseconds float64) time.Duration {
	return time.Duration(milliseconds * float64(time.Millisecond))
}

func signalling(up, down time.Duration) string {
	if up+down == 0 {
		return "unshaped: the HTTPS page and WebSocket signalling bypass the shaper; only the control relay can stall or reset them"
	}
	return fmt.Sprintf("delayed: the HTTPS page and WebSocket signalling take %v up and %v down, plus one round trip per new connection", up, down)
}

type tracedBroker struct {
	next view.Broker
	mu   sync.Mutex
	into *json.Encoder
}

type messageLine struct {
	At      float64 `json:"t"`
	Type    string  `json:"type"`
	Kind    string  `json:"kind,omitempty"`
	Bitrate int     `json:"bitrate,omitempty"`
	MaxFPS  int     `json:"max_fps,omitempty"`
}

func (b *tracedBroker) Send(message any) error {
	var shape struct {
		Type    string `json:"type"`
		Bitrate int    `json:"bitrate"`
		MaxFPS  int    `json:"max_fps"`
		Message struct {
			Type string `json:"type"`
		} `json:"message"`
	}
	if encoded, err := json.Marshal(message); err == nil {
		json.Unmarshal(encoded, &shape)
	}
	b.mu.Lock()
	b.into.Encode(messageLine{At: float64(time.Now().UnixMicro()) / 1000, Type: shape.Type, Kind: shape.Message.Type, Bitrate: shape.Bitrate, MaxFPS: shape.MaxFPS})
	b.mu.Unlock()
	return b.next.Send(message)
}

func loopbackPeer() *apitype.WhoIsResponse {
	addresses := []netip.Prefix{netip.MustParsePrefix("127.0.0.1/32")}
	if interfaces, err := net.InterfaceAddrs(); err == nil {
		for _, address := range interfaces {
			if prefix, err := netip.ParsePrefix(address.String()); err == nil && prefix.Addr().Is4() && !prefix.Addr().IsLoopback() {
				addresses = append(addresses, netip.PrefixFrom(prefix.Addr(), 32))
			}
		}
	}
	return &apitype.WhoIsResponse{
		Node:        &tailcfg.Node{StableID: "nViewbench", Name: "viewbench.", Addresses: addresses},
		UserProfile: &tailcfg.UserProfile{LoginName: "viewbench"},
	}
}

func selfSigned(host string) (tls.Certificate, error) {
	key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		return tls.Certificate{}, err
	}
	serial, err := rand.Int(rand.Reader, big.NewInt(1<<62))
	if err != nil {
		return tls.Certificate{}, err
	}
	template := &x509.Certificate{
		SerialNumber: serial,
		Subject:      pkix.Name{CommonName: host},
		DNSNames:     []string{host},
		NotBefore:    time.Now().Add(-time.Hour),
		NotAfter:     time.Now().Add(24 * time.Hour),
		KeyUsage:     x509.KeyUsageDigitalSignature,
		ExtKeyUsage:  []x509.ExtKeyUsage{x509.ExtKeyUsageServerAuth},
	}
	der, err := x509.CreateCertificate(rand.Reader, template, template, &key.PublicKey, key)
	if err != nil {
		return tls.Certificate{}, err
	}
	return tls.Certificate{Certificate: [][]byte{der}, PrivateKey: key}, nil
}

type requestLine struct {
	At   float64 `json:"t"`
	Kind string  `json:"kind"`
}

func requestKind(path string) string {
	switch {
	case strings.HasSuffix(path, "/ws"):
		return "ws"
	case strings.HasSuffix(path, "/"):
		return "page"
	case strings.HasPrefix(path, "/h/"):
		return "asset"
	}
	return "other"
}

func logRequests(next http.Handler, into io.Writer) http.Handler {
	var mu sync.Mutex
	encoder := json.NewEncoder(into)
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		mu.Lock()
		encoder.Encode(requestLine{At: float64(time.Now().UnixMicro()) / 1000, Kind: requestKind(r.URL.Path)})
		mu.Unlock()
		next.ServeHTTP(w, r)
	})
}

type controlRequest struct {
	Op      string  `json:"op"`
	Seconds float64 `json:"seconds"`
	UDP     bool    `json:"udp"`
	TCP     bool    `json:"tcp"`
}

type controlReply struct {
	At        float64      `json:"t"`
	Op        string       `json:"op"`
	Error     string       `json:"error,omitempty"`
	Banned    string       `json:"banned,omitempty"`
	Reset     int          `json:"reset"`
	Open      int          `json:"open_tcp"`
	Accepted  int          `json:"accepted_tcp"`
	Down      shape.Counts `json:"down"`
	Up        shape.Counts `json:"up"`
	Requested float64      `json:"seconds,omitempty"`
}

func answerControls(listener net.Listener, shaped *shape.Conn, relay *shape.Relay) {
	for {
		conn, err := listener.Accept()
		if err != nil {
			return
		}
		go func() {
			defer conn.Close()
			scanner := bufio.NewScanner(conn)
			encoder := json.NewEncoder(conn)
			for scanner.Scan() {
				var request controlRequest
				reply := controlReply{Op: request.Op}
				if err := json.Unmarshal(scanner.Bytes(), &request); err != nil {
					reply.Error = err.Error()
				} else {
					reply = control(request, shaped, relay)
				}
				reply.At = float64(time.Now().UnixMicro()) / 1000
				reply.Open = relay.Open()
				reply.Accepted = len(relay.Accepted())
				reply.Down, reply.Up = shaped.Counts()
				encoder.Encode(reply)
			}
		}()
	}
}

func control(request controlRequest, shaped *shape.Conn, relay *shape.Relay) controlReply {
	reply := controlReply{Op: request.Op, Requested: request.Seconds}
	duration := time.Duration(request.Seconds * float64(time.Second))
	switch request.Op {
	case "counts":
	case "blackout":
		if request.UDP {
			shaped.Blackout(duration)
		}
		if request.TCP {
			relay.Stall(duration)
		}
	case "reset_tcp":
		reply.Reset = relay.Reset()
	case "switch":
		if banned, ok := shaped.BanLatest(); ok {
			reply.Banned = banned.String()
		}
		reply.Reset = relay.Reset()
	default:
		reply.Error = "unknown op"
	}
	return reply
}
