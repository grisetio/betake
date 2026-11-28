package view_test

import (
	"bufio"
	"bytes"
	"encoding/json"
	"fmt"
	"image"
	"image/color"
	"image/draw"
	"image/jpeg"
	"io"
	"log"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"strings"
	"testing"
	"time"

	"betake/tailnet/internal/rtc"
	"betake/tailnet/internal/view"
	"betake/tailnet/internal/view/viewtest"
)

const (
	phoneFrameWidth  = 1280
	phoneFrameHeight = 720
)

func phoneFrame(t *testing.T) []byte {
	t.Helper()
	picture := image.NewRGBA(image.Rect(0, 0, phoneFrameWidth, phoneFrameHeight))
	draw.Draw(picture, picture.Bounds(), &image.Uniform{C: color.RGBA{40, 90, 160, 255}}, image.Point{}, draw.Src)
	var encoded bytes.Buffer
	if err := jpeg.Encode(&encoded, picture, nil); err != nil {
		t.Fatal(err)
	}
	return encoded.Bytes()
}

func TestServeTheFramesViewToAPhoneBrowser(t *testing.T) {
	if os.Getenv("BETAKE_VIEW_PHONE") != "1" {
		t.Skip("set BETAKE_VIEW_PHONE=1 to serve the view to crates/betake-live/tests/tailnet_phone_viewer.rs")
	}
	conn, err := net.ListenUDP("udp4", &net.UDPAddr{IP: net.IPv4(127, 0, 0, 1)})
	if err != nil {
		t.Fatal(err)
	}
	engine := rtc.NewEngine(conn, &rtc.Sources{}, rtc.Options{IncludeLoopback: true})
	defer engine.Close()
	f := &fixture{t: t, broker: viewtest.NewBroker(), node: viewerNode}
	f.server = view.New(view.Config{Host: host, Engine: engine, Broker: f.broker})
	defer f.server.Close()
	f.http = httptest.NewUnstartedServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		f.server.ServeHTTP(w, r.WithContext(view.WithPeer(r.Context(), peer(f.node))))
	}))
	f.http.Config.ErrorLog = log.New(io.Discard, "", 0)
	f.http.StartTLS()
	defer f.http.Close()
	f.open(handoffID)
	f.handle(view.Fallback{Type: "fallback", Handoff: handoffID, Reason: view.FallbackNoH264}, nil)

	out := json.NewEncoder(os.Stdout)
	_ = out.Encode(map[string]any{
		"type": "serving",
		"url":  "https://" + host + "/h/" + handoffID + "/",
		"port": strings.TrimPrefix(f.http.URL[strings.LastIndex(f.http.URL, ":"):], ":"),
	})
	commands := make(chan map[string]any)
	go func() {
		scanner := bufio.NewScanner(os.Stdin)
		for scanner.Scan() {
			var command map[string]any
			if json.Unmarshal(scanner.Bytes(), &command) == nil {
				commands <- command
			}
		}
		close(commands)
	}()
	frame := phoneFrame(t)
	header := json.RawMessage(fmt.Sprintf(`{"type":"frame","codec":"jpeg","width":%d,"height":%d}`, phoneFrameWidth, phoneFrameHeight))
	ticker := time.NewTicker(250 * time.Millisecond)
	defer ticker.Stop()
	deadline := time.After(5 * time.Minute)
	for {
		select {
		case <-ticker.C:
			f.media(handoffID, header, frame)
		case message := <-f.broker.Messages:
			if message["type"] == "input" || message["type"] == "report" {
				_ = out.Encode(map[string]any{"type": "input", "message": json.RawMessage(message["message"].(string))})
			}
		case command, open := <-commands:
			if !open {
				return
			}
			if outcome, ok := command["close"].(string); ok {
				f.handle(view.Close{Type: "close", Handoff: handoffID, Outcome: outcome}, nil)
				continue
			}
			report, _ := json.Marshal(command)
			f.handle(view.Control{Type: "control", Handoff: handoffID, Message: report}, nil)
		case <-deadline:
			t.Fatal("the phone browser test did not finish")
		}
	}
}
