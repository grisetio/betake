package main

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"log"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"tailscale.com/envknob"
	"tailscale.com/logtail"
	"tailscale.com/tsnet"
	"tailscale.com/tstest/integration/testcontrol"
	"tailscale.com/types/logger"
	"tailscale.com/types/logid"

	"live-web/tailnet/internal/pipe"
	"live-web/tailnet/internal/serve"
	"live-web/tailnet/internal/serve/servetest"
	"live-web/tailnet/internal/statedir"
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
	dir, err := statedir.Prepare(t.TempDir())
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
		s.done <- serveNode(ctx, node, dir, pipe.New(helperEnd), servePolicy{UDPPort: viewUDPPort, Poll: servePoll, Logf: log.Printf})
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

const uploadChild = "LIVE_WEB_TAILNET_UPLOAD_CHILD"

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
		if r.Method == http.MethodPost && strings.HasPrefix(r.URL.Path, "/c/live-web.test/") {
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
		Collection:   "live-web.test",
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
