package main

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"syscall"
	"testing"
	"time"

	"tailscale.com/envknob"
	"tailscale.com/logtail"
	"tailscale.com/net/netns"
	"tailscale.com/tsnet"
	"tailscale.com/tstest/integration/testcontrol"
	"tailscale.com/types/logger"
	"tailscale.com/types/logid"

	"betake/tailnet/internal/pipe"
	"betake/tailnet/internal/serve"
	"betake/tailnet/internal/serve/servetest"
	"betake/tailnet/internal/statedir"
	"betake/tailnet/internal/view"
)

const (
	servePoll   = 100 * time.Millisecond
	serveWait   = 45 * time.Second
	viewUDPPort = 41700
)

type serving struct {
	node   *tsnet.Server
	broker *pipe.Conn
	frames <-chan pipe.Frame
	done   chan error
	mu     sync.Mutex
	seen   []string
}

func startServing(t *testing.T, control *testcontrol.Server, port uint16, signedIn bool) *serving {
	t.Helper()
	dir, err := statedir.Prepare(filepath.Join(t.TempDir(), "tailnet"))
	if err != nil {
		t.Fatal(err)
	}
	node := quietNode(dir, "view")
	node.ControlURL = control.HTTPTestServer.URL
	node.Port = port
	t.Cleanup(func() { node.Close() })
	if signedIn {
		ctx, cancel := context.WithTimeout(context.Background(), serveWait)
		defer cancel()
		if _, err := node.Up(ctx); err != nil {
			t.Fatal(err)
		}
	}
	helperEnd, brokerEnd := net.Pipe()
	broker := pipe.New(brokerEnd)
	frames, _ := serve.Receive(broker)
	s := &serving{node: node, broker: broker, frames: frames, done: make(chan error, 1)}
	ctx, cancel := context.WithCancel(context.Background())
	go func() {
		defer helperEnd.Close()
		s.done <- serveNode(ctx, node, pipe.New(helperEnd), servePolicy{UDPPort: viewUDPPort, Poll: servePoll, Logf: log.Printf})
	}()
	t.Cleanup(func() {
		cancel()
		brokerEnd.Close()
		select {
		case <-s.done:
		case <-time.After(serveWait):
		}
	})
	return s
}

func (s *serving) await(t *testing.T, kind string, accept func(map[string]any) bool) map[string]any {
	t.Helper()
	timeout := time.After(serveWait)
	for {
		select {
		case frame, open := <-s.frames:
			if !open {
				select {
				case err := <-s.done:
					s.done <- err
					t.Fatalf("the helper closed the pipe before %q: %v after %v", kind, err, s.seen)
				case <-time.After(serveWait):
					t.Fatalf("the helper closed the pipe before %q", kind)
				}
			}
			s.mu.Lock()
			s.seen = append(s.seen, string(frame.Header))
			s.mu.Unlock()
			var message map[string]any
			if err := json.Unmarshal(frame.Header, &message); err != nil {
				t.Fatal(err)
			}
			if message["type"] == kind && (accept == nil || accept(message)) {
				return message
			}
		case <-timeout:
			t.Fatalf("the broker got no %q message", kind)
		}
	}
}

func (s *serving) exited(t *testing.T) {
	t.Helper()
	select {
	case err := <-s.done:
		if err != nil {
			t.Fatalf("serve: %v", err)
		}
		s.done <- nil
	case <-time.After(serveWait):
		t.Fatal("the helper kept serving")
	}
	for frame := range s.frames {
		s.mu.Lock()
		s.seen = append(s.seen, string(frame.Header))
		s.mu.Unlock()
	}
}

func state(want serve.NodeState) func(map[string]any) bool {
	return func(message map[string]any) bool { return message["state"] == string(want) }
}

func TestServeReportsNeedsLoginAndExitsWithoutTheSignInLink(t *testing.T) {
	if testing.Short() {
		t.Skip("starts a tsnet node")
	}
	var logs bytes.Buffer
	log.SetOutput(&logs)
	t.Cleanup(func() { log.SetOutput(os.Stderr) })
	control := servetest.StartControl(t, func(c *testcontrol.Server) { c.RequireAuth = true })
	s := startServing(t, control, 0, false)
	s.await(t, "node", state(serve.NodeNeedsLogin))
	s.exited(t)

	client, err := s.node.LocalClient()
	if err != nil {
		t.Fatal(err)
	}
	var link string
	for deadline := time.Now().Add(serveWait); link == "" && time.Now().Before(deadline); time.Sleep(servePoll) {
		if status, err := client.StatusWithoutPeers(context.Background()); err == nil {
			link = status.AuthURL
		}
	}
	if !strings.Contains(link, "/auth/") {
		t.Fatalf("the test control server offered no sign-in link: %q", link)
	}
	written := strings.Join(s.seen, "\n") + logs.String()
	for _, leak := range []string{link, "/auth/", control.HTTPTestServer.URL} {
		if strings.Contains(written, leak) {
			t.Fatalf("the sign-in link reached the broker or the log: %s", written)
		}
	}
}

func TestServeStopsServingWhenTheNodeIsTagged(t *testing.T) {
	if testing.Short() {
		t.Skip("starts a tsnet node")
	}
	control := servetest.StartControl(t, nil)
	s := startServing(t, control, 0, true)
	s.await(t, "node", state(serve.NodeRunning))
	s.await(t, "ready", nil)
	client, err := s.node.LocalClient()
	if err != nil {
		t.Fatal(err)
	}
	status, err := client.StatusWithoutPeers(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	tagged := control.Node(status.Self.PublicKey).Clone()
	tagged.Tags = []string{"tag:server"}
	control.UpdateNode(tagged)
	s.await(t, "node", func(message map[string]any) bool { return message["tagged"] == true })
	s.exited(t)
}

type hostSocket struct {
	protocol string
	name     string
	listen   bool
}

func hostSockets(t *testing.T) map[string]hostSocket {
	t.Helper()
	lsof, err := exec.LookPath("lsof")
	if err != nil {
		lsof = "/usr/sbin/lsof"
	}
	out, err := exec.Command(lsof, "-n", "-P", "-a", "-p", strconv.Itoa(os.Getpid()), "-i", "-F", "fPnT").Output()
	var exit *exec.ExitError
	if err != nil && !(errors.As(err, &exit) && len(out) == 0) {
		t.Fatalf("lsof: %v", err)
	}
	sockets := map[string]hostSocket{}
	var fd string
	var current hostSocket
	flush := func() {
		if fd != "" && current.name != "" {
			sockets[fd+" "+current.protocol+" "+current.name] = current
		}
	}
	for _, line := range strings.Split(string(out), "\n") {
		if line == "" {
			continue
		}
		switch line[0] {
		case 'f':
			flush()
			fd, current = line[1:], hostSocket{}
		case 'P':
			current.protocol = line[1:]
		case 'n':
			current.name = line[1:]
		case 'T':
			if line[1:] == "ST=LISTEN" {
				current.listen = true
			}
		}
	}
	flush()
	return sockets
}

func freeUDPPort(t *testing.T) uint16 {
	t.Helper()
	conn, err := net.ListenPacket("udp4", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer conn.Close()
	return uint16(conn.LocalAddr().(*net.UDPAddr).Port)
}

func TestServingHoldsNoSocketOnAHostInterfaceBesidesWireGuard(t *testing.T) {
	if testing.Short() {
		t.Skip("starts a tsnet node")
	}
	control := servetest.StartControl(t, nil)
	wireGuard := freeUDPPort(t)
	before := hostSockets(t)
	s := startServing(t, control, wireGuard, true)
	s.await(t, "ready", nil)
	if err := s.broker.Send(view.Open{
		Type: "open", Handoff: "h_sockets", Site: "bank.example", Reason: "Sign in",
		Profile: "constrained-baseline", Caps: view.Caps{Min: 100_000, Initial: 1_000_000, Max: 4_000_000}, PathPoints: 128,
	}); err != nil {
		t.Fatal(err)
	}
	s.await(t, "opened", nil)
	added := 0
	for key, socket := range hostSockets(t) {
		if _, existed := before[key]; existed {
			continue
		}
		added++
		local, _, _ := strings.Cut(socket.name, "->")
		port := local[strings.LastIndex(local, ":")+1:]
		switch {
		case socket.listen:
			t.Errorf("the helper listens on a host interface: %s %s", socket.protocol, socket.name)
		case port == "443" || port == strconv.Itoa(viewUDPPort):
			t.Errorf("the view's port is on a host interface: %s %s", socket.protocol, socket.name)
		case socket.protocol == "UDP" && !strings.Contains(socket.name, "->") && port != strconv.Itoa(int(wireGuard)):
			t.Errorf("the helper holds a UDP socket besides WireGuard's: %s", socket.name)
		case socket.protocol == "TCP" && !strings.Contains(socket.name, "->"):
			t.Errorf("the helper holds an unconnected TCP socket: %s", socket.name)
		}
	}
	if added == 0 {
		t.Fatal("lsof saw none of the node's sockets, so it proves nothing")
	}
}

const uploadChild = "BETAKE_TAILNET_UPLOAD_CHILD"

func TestIsolateTurnsLogUploadOffAndDropsSignInVariables(t *testing.T) {
	for _, isolated := range []bool{false, true} {
		child := exec.Command(os.Args[0], "-test.run=^TestLogUploadChild$", "-test.count=1", "-test.v")
		child.Env = append(os.Environ(), uploadChild+"="+strconv.FormatBool(isolated),
			"TS_AUTHKEY=tskey-auth-test", "TSNET_FORCE_LOGIN=1", "TS_CLIENT_SECRET=secret")
		out, err := child.CombinedOutput()
		if err != nil {
			t.Fatalf("child: %v\n%s", err, out)
		}
		want := "uploads=true no_logs=false keys=true"
		if isolated {
			want = "uploads=false no_logs=true keys=false"
		}
		if !strings.Contains(string(out), want) {
			t.Fatalf("isolated=%v: want %q in\n%s", isolated, want, out)
		}
	}
}

func TestLogUploadChild(t *testing.T) {
	mode := os.Getenv(uploadChild)
	if mode == "" {
		t.Skip("runs only as the child of TestIsolateTurnsLogUploadOffAndDropsSignInVariables")
	}
	var uploads atomic.Int32
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		io.Copy(io.Discard, r.Body)
		if r.Method == http.MethodPost && strings.HasPrefix(r.URL.Path, "/c/betake.test/") {
			uploads.Add(1)
		}
	}))
	defer server.Close()
	if mode == "true" {
		isolate()
	}
	private, err := logid.NewPrivateID()
	if err != nil {
		t.Fatal(err)
	}
	uploader := logtail.NewLogger(logtail.Config{
		Collection:   "betake.test",
		PrivateID:    private,
		BaseURL:      server.URL,
		HTTPC:        server.Client(),
		Stderr:       io.Discard,
		FlushDelayFn: func() time.Duration { return 0 },
	}, logger.Discard)
	uploader.Logf("a line for the log service")
	uploader.StartFlush()
	for deadline := time.Now().Add(3 * time.Second); uploads.Load() == 0 && time.Now().Before(deadline); {
		time.Sleep(10 * time.Millisecond)
	}
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	uploader.Shutdown(ctx)
	keys := os.Getenv("TS_AUTHKEY") != "" || os.Getenv("TSNET_FORCE_LOGIN") != "" || os.Getenv("TS_CLIENT_SECRET") != ""
	fmt.Printf("uploads=%v no_logs=%v keys=%v\n", uploads.Load() > 0, envknob.NoLogsNoSupport(), keys)
}

const (
	pipeChildControl = "BETAKE_TAILNET_PIPE_CHILD_CONTROL"
	pipeChildState   = "BETAKE_TAILNET_PIPE_CHILD_STATE"
	pipeChildFD      = "BETAKE_TAILNET_PIPE_CHILD_FD"
)

func servePipeChild(t *testing.T, control string) {
	fd, err := strconv.Atoi(os.Getenv(pipeChildFD))
	if err != nil {
		t.Fatal(err)
	}
	netns.SetEnabled(false)
	err = serveOnPipe(os.Getenv(pipeChildState), fd, func(dir string) *tsnet.Server {
		node := quietNode(dir, "view")
		node.ControlURL = control
		ctx, cancel := context.WithTimeout(context.Background(), serveWait)
		defer cancel()
		if _, err := node.Up(ctx); err != nil {
			t.Fatal(err)
		}
		return node
	}, servePolicy{UDPPort: viewUDPPort, Poll: servePoll, Logf: log.Printf})
	if err != nil {
		t.Fatal(err)
	}
}

func TestServeExchangesFramesOnStandardInputOrAnInheritedDescriptor(t *testing.T) {
	if control := os.Getenv(pipeChildControl); control != "" {
		servePipeChild(t, control)
		return
	}
	for _, fd := range []int{-1, 1, 2} {
		if err := serveOnPipe(t.TempDir(), fd, nil, servePolicy{}); err == nil || !strings.Contains(err.Error(), "-pipe-fd") {
			t.Fatalf("-pipe-fd %d: %v", fd, err)
		}
	}
	if testing.Short() {
		t.Skip("starts a tsnet node")
	}
	for _, fd := range []int{0, 3} {
		t.Run(strconv.Itoa(fd), func(t *testing.T) {
			control := servetest.StartControl(t, nil)
			pair, err := syscall.Socketpair(syscall.AF_UNIX, syscall.SOCK_STREAM, 0)
			if err != nil {
				t.Fatal(err)
			}
			syscall.CloseOnExec(pair[0])
			syscall.CloseOnExec(pair[1])
			if err := syscall.SetNonblock(pair[1], true); err != nil {
				t.Fatal(err)
			}
			ours, theirs := os.NewFile(uintptr(pair[0]), "broker"), os.NewFile(uintptr(pair[1]), "helper")
			conn, err := net.FileConn(ours)
			ours.Close()
			if err != nil {
				t.Fatal(err)
			}
			defer conn.Close()

			var output bytes.Buffer
			child := exec.Command(os.Args[0], "-test.run=^TestServeExchangesFramesOnStandardInputOrAnInheritedDescriptor$", "-test.count=1")
			child.Env = append(os.Environ(),
				pipeChildControl+"="+control.HTTPTestServer.URL,
				pipeChildState+"="+filepath.Join(t.TempDir(), "tailnet"),
				pipeChildFD+"="+strconv.Itoa(fd))
			child.Stdout, child.Stderr = &output, &output
			if fd == 0 {
				child.Stdin = theirs
			} else {
				child.ExtraFiles = []*os.File{theirs}
			}
			err = child.Start()
			theirs.Close()
			if err != nil {
				t.Fatal(err)
			}
			broker := pipe.New(conn)
			frames, _ := serve.Receive(broker)
			s := &serving{broker: broker, frames: frames, done: make(chan error, 1)}
			go func() { s.done <- child.Wait() }()
			t.Cleanup(func() {
				child.Process.Kill()
				select {
				case <-s.done:
				case <-time.After(serveWait):
				}
				if t.Failed() {
					t.Logf("helper output:\n%s", output.String())
				}
			})

			s.await(t, "ready", nil)
			if err := broker.Send(map[string]string{"type": "unheard-of"}); err != nil {
				t.Fatal(err)
			}
			refused := s.await(t, "refused", nil)
			if refused["detail"] != "unknown broker message unheard-of" {
				t.Fatalf("refused = %v", refused)
			}
			if err := conn.(*net.UnixConn).CloseWrite(); err != nil {
				t.Fatal(err)
			}
			s.exited(t)
		})
	}
}
