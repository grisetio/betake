package viewtest

import (
	"context"
	"encoding/binary"
	"encoding/json"
	"errors"
	"net/http"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/coder/websocket"
	"github.com/pion/webrtc/v4"

	"betake/tailnet/internal/rtc/rtctest"
)

type Broker struct {
	Messages chan map[string]any
}

func NewBroker() *Broker { return &Broker{Messages: make(chan map[string]any, 4096)} }

func (b *Broker) Send(message any) error {
	data, err := json.Marshal(message)
	if err != nil {
		return err
	}
	var decoded map[string]any
	json.Unmarshal(data, &decoded)
	b.Messages <- decoded
	return nil
}

func (b *Broker) Await(t testing.TB, kind string) map[string]any {
	t.Helper()
	timeout := time.After(20 * time.Second)
	for {
		select {
		case message := <-b.Messages:
			if message["type"] == kind {
				return message
			}
		case <-timeout:
			t.Fatalf("the broker got no %q message", kind)
		}
	}
}

type Frame struct {
	Width, Height int
	JPEG          []byte
}

type Client struct {
	t         testing.TB
	WS        *websocket.Conn
	RTC       *rtctest.Viewer
	Handoff   map[string]any
	Received  chan map[string]any
	Frames    chan Frame
	Fallback  string
	framed    atomic.Bool
	mu        sync.Mutex
	seen      []map[string]any
	done      chan struct{}
	status    websocket.StatusCode
	connectMS time.Duration
	options   rtctest.Options
	answered  chan string
	peerGone  chan struct{}
}

type Dial struct {
	URL     string
	Host    string
	Origin  string
	Client  *http.Client
	Options rtctest.Options
	Viewer  string
}

func Connect(t testing.TB, dial Dial) (*Client, error) {
	t.Helper()
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	url := dial.URL
	if dial.Viewer != "" {
		url += "?viewer=" + dial.Viewer
	}
	conn, response, err := websocket.Dial(ctx, url, &websocket.DialOptions{
		HTTPClient: dial.Client,
		Host:       dial.Host,
		HTTPHeader: http.Header{"Origin": {dial.Origin}},
	})
	if err != nil {
		if response != nil {
			return nil, &StatusError{Code: response.StatusCode}
		}
		return nil, err
	}
	conn.SetReadLimit(64 << 20)
	client := &Client{
		t: t, WS: conn, Received: make(chan map[string]any, 256), Frames: make(chan Frame, 64),
		options: dial.Options, answered: make(chan string, 4), peerGone: make(chan struct{}, 4), done: make(chan struct{}),
	}
	t.Cleanup(func() { conn.CloseNow() })
	go client.read()
	select {
	case <-client.done:
		return nil, errors.New("the WebSocket closed before the handoff")
	case message := <-client.Received:
		if message["type"] != "handoff" {
			return nil, errors.New("the first message is not the handoff")
		}
		client.Handoff = message
		client.connectMS = time.Duration(message["connect_ms"].(float64)) * time.Millisecond
	case <-ctx.Done():
		return nil, ctx.Err()
	}
	return client, nil
}

type StatusError struct{ Code int }

func (e *StatusError) Error() string { return http.StatusText(e.Code) }

func (c *Client) read() {
	for {
		kind, data, err := c.WS.Read(context.Background())
		if err != nil {
			c.status = websocket.CloseStatus(err)
			close(c.done)
			return
		}
		if kind == websocket.MessageBinary {
			if len(data) >= 8 {
				c.Frames <- Frame{int(binary.BigEndian.Uint32(data[:4])), int(binary.BigEndian.Uint32(data[4:8])), data[8:]}
			}
			continue
		}
		var message map[string]any
		if json.Unmarshal(data, &message) != nil {
			continue
		}
		c.record(message)
		if message["type"] == "frames" || message["frames"] == true {
			c.framed.Store(true)
		}
		if message["type"] == "answer" {
			c.answered <- message["sdp"].(string)
			continue
		}
		if message["type"] == "peer_gone" {
			c.peerGone <- struct{}{}
			continue
		}
		c.Received <- message
	}
}

func (c *Client) Signal(message any) {
	data, _ := json.Marshal(message)
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	if err := c.WS.Write(ctx, websocket.MessageText, data); err != nil {
		c.t.Errorf("signal: %v", err)
	}
}

func placeholdersOnly(candidates []string) bool {
	for _, candidate := range candidates {
		if !rtctest.Placeholders([]string{candidate}) {
			return false
		}
	}
	return true
}

func (c *Client) Start(restartable bool) string {
	c.t.Helper()
	options := c.options
	options.Video = true
	c.RTC = rtctest.New(c.t, options)
	connected := make(chan struct{})
	var once sync.Once
	c.RTC.Peer.OnConnectionStateChange(func(state webrtc.PeerConnectionState) {
		if state == webrtc.PeerConnectionStateConnected {
			once.Do(func() { close(connected) })
		}
	})
	offer := c.RTC.Offer(c.t, false)
	c.Signal(map[string]string{"type": "offer", "sdp": offer.SDP})
	timer := time.NewTimer(c.connectMS)
	defer timer.Stop()
	gathered := c.RTC.Candidates
	for {
		select {
		case sdp := <-c.answered:
			if err := c.RTC.Peer.SetRemoteDescription(webrtc.SessionDescription{Type: webrtc.SDPTypeAnswer, SDP: sdp}); err != nil {
				c.t.Fatal(err)
			}
		case candidates := <-gathered:
			gathered = nil
			if placeholdersOnly(candidates) {
				return c.FallBack("no_candidates")
			}
		case <-connected:
			return "webrtc"
		case <-timer.C:
			return c.FallBack("ice_timeout")
		}
	}
}

func (c *Client) Restart() {
	c.t.Helper()
	offer := c.RTC.Offer(c.t, true)
	c.Signal(map[string]string{"type": "offer", "sdp": offer.SDP})
	select {
	case sdp := <-c.answered:
		if err := c.RTC.Peer.SetRemoteDescription(webrtc.SessionDescription{Type: webrtc.SDPTypeAnswer, SDP: sdp}); err != nil {
			c.t.Fatal(err)
		}
	case <-time.After(10 * time.Second):
		c.t.Fatal("no answer to the ICE restart")
	}
}

func (c *Client) Recover() {
	c.t.Helper()
	offer := c.RTC.Offer(c.t, true)
	c.Signal(map[string]string{"type": "offer", "sdp": offer.SDP})
	select {
	case sdp := <-c.answered:
		if err := c.RTC.Peer.SetRemoteDescription(webrtc.SessionDescription{Type: webrtc.SDPTypeAnswer, SDP: sdp}); err != nil {
			c.t.Fatal(err)
		}
	case <-c.peerGone:
		c.RTC.Peer.Close()
		if transport := c.Start(false); transport != "webrtc" {
			c.t.Fatalf("a fresh peer fell back to %s", transport)
		}
	case <-time.After(10 * time.Second):
		c.t.Fatal("no reply to the ICE restart")
	}
}

func (c *Client) FallBack(reason string) string {
	c.Fallback = reason
	if c.RTC != nil {
		c.RTC.Peer.Close()
	}
	c.Signal(map[string]string{"type": "fallback", "reason": reason})
	return "websocket"
}

func (c *Client) Send(message string) error {
	if c.Fallback != "" || c.framed.Load() {
		c.Signal(map[string]any{"type": "input", "message": json.RawMessage(message)})
		return nil
	}
	return c.RTC.Input.SendText(message)
}

func (c *Client) Await(kind string) map[string]any {
	c.t.Helper()
	timeout := time.After(20 * time.Second)
	for {
		select {
		case message := <-c.Received:
			if message["type"] == kind {
				return message
			}
		case <-c.done:
			select {
			case message := <-c.Received:
				if message["type"] == kind {
					return message
				}
				continue
			default:
			}
			c.t.Fatalf("the WebSocket closed with %d before %q", c.status, kind)
		case text := <-c.controlIn():
			var message map[string]any
			json.Unmarshal([]byte(text), &message)
			c.record(message)
			if message["type"] == kind {
				return message
			}
		case <-timeout:
			c.t.Fatalf("the view got no %q message", kind)
		}
	}
}

func (c *Client) Done() <-chan struct{} { return c.done }

func (c *Client) Closed(t testing.TB) websocket.StatusCode {
	t.Helper()
	select {
	case <-c.done:
		return c.status
	case <-time.After(10 * time.Second):
		t.Fatal("the WebSocket stayed open")
		return 0
	}
}

func (c *Client) record(message map[string]any) {
	c.mu.Lock()
	c.seen = append(c.seen, message)
	c.mu.Unlock()
}

func (c *Client) Seen() []map[string]any {
	c.mu.Lock()
	defer c.mu.Unlock()
	return append([]map[string]any(nil), c.seen...)
}

func (c *Client) controlIn() chan string {
	if c.RTC == nil {
		return nil
	}
	return c.RTC.ControlIn
}

func Mentions(message map[string]any, words ...string) bool {
	data, _ := json.Marshal(message)
	text := strings.ToLower(string(data))
	for _, word := range words {
		if strings.Contains(text, strings.ToLower(word)) {
			return true
		}
	}
	return false
}
