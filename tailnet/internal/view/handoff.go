package view

import (
	"context"
	"encoding/binary"
	"encoding/json"
	"errors"
	"net/http"
	"net/netip"
	"regexp"
	"slices"
	"strings"
	"sync"
	"time"

	"github.com/coder/websocket"
	"github.com/pion/webrtc/v4"
	"tailscale.com/client/tailscale/apitype"

	"betake/tailnet/internal/media"
	"betake/tailnet/internal/rtc"
)

const (
	unitHistory     = 240
	stillLowWater   = 256 << 10
	jpegFrameHeader = 8
	closeEnded      = websocket.StatusNormalClosure
	closeReplaced   = websocket.StatusCode(4002)
	maxSuperseded   = 32
	maxAnswered     = 8
)

var viewerIdentity = regexp.MustCompile(`^[0-9a-f]{32}$`)

type handoff struct {
	server  *Server
	open    Open
	profile string
	mu      sync.Mutex
	caps    Caps
	viewer  *session
	ended   bool
	frames  string

	superseded []string
}

func (h *handoff) id() string { return h.open.Handoff }

func (h *handoff) setCaps(caps Caps) {
	h.mu.Lock()
	h.caps = caps
	h.mu.Unlock()
}

func (h *handoff) current() *session {
	h.mu.Lock()
	defer h.mu.Unlock()
	return h.viewer
}

func (h *handoff) useFrames(reason string) {
	h.mu.Lock()
	h.frames = reason
	viewer := h.viewer
	h.mu.Unlock()
	if viewer != nil {
		viewer.write(framesMessage{Type: "frames"})
		viewer.fallBack(reason)
	}
}

func (h *handoff) framesOnly() string {
	h.mu.Lock()
	defer h.mu.Unlock()
	return h.frames
}

func (h *handoff) control(message json.RawMessage) {
	if viewer := h.current(); viewer != nil {
		viewer.sendControl(controlMessage{Type: "control", Message: message})
	}
}

func (h *handoff) media(header json.RawMessage, payload []byte) {
	viewer := h.current()
	if viewer == nil {
		return
	}
	kind, codec, err := media.Codec(header)
	if err != nil {
		return
	}
	switch {
	case kind == "frame" && codec == media.CodecH264:
		if unit, err := media.ParseUnit(header, payload); err == nil {
			viewer.unit(unit, payload)
		}
	case kind == "still" && codec == media.CodecPNG:
		if still, err := media.ParseStill(header, payload); err == nil {
			viewer.queueStill(still, payload)
		}
	case kind == "frame" && codec == media.CodecJPEG:
		if frame, err := media.ParseJPEG(header, payload); err == nil {
			viewer.queueJPEG(frame, payload)
		}
	}
}

func (h *handoff) end(outcome string) {
	h.mu.Lock()
	h.ended = true
	viewer := h.viewer
	h.mu.Unlock()
	if viewer != nil {
		viewer.finish(endedMessage{Type: "ended", Outcome: outcome}, closeEnded)
	}
}

func (h *handoff) supersede(identity string) {
	if identity == "" || slices.Contains(h.superseded, identity) {
		return
	}
	h.superseded = append(h.superseded, identity)
	if len(h.superseded) > maxSuperseded {
		h.superseded = slices.Delete(h.superseded, 0, len(h.superseded)-maxSuperseded)
	}
}

func (h *handoff) connect(w http.ResponseWriter, r *http.Request, peer *apitype.WhoIsResponse) {
	identity := r.URL.Query().Get("viewer")
	if identity != "" && !viewerIdentity.MatchString(identity) {
		http.Error(w, "bad viewer", http.StatusBadRequest)
		return
	}
	conn, err := websocket.Accept(w, r, &websocket.AcceptOptions{OriginPatterns: []string{h.server.config.Host}})
	if err != nil {
		return
	}
	conn.SetReadLimit(signalBytes)
	ctx, cancel := context.WithCancel(context.Background())
	s := &session{
		handoff: h, identity: identity, addresses: addressesOf(peer), peer: peer, ws: conn,
		ctx: ctx, cancel: cancel, wake: make(chan struct{}, 1), done: make(chan struct{}),
	}
	h.mu.Lock()
	if h.ended {
		h.mu.Unlock()
		cancel()
		conn.Close(closeEnded, "")
		return
	}
	if identity != "" && slices.Contains(h.superseded, identity) {
		h.mu.Unlock()
		cancel()
		s.write(replacedMessage{Type: "replaced"})
		conn.Close(closeReplaced, "")
		return
	}
	earlier := h.viewer
	resumed := earlier != nil && identity != "" && earlier.identity == identity
	if earlier != nil && !resumed {
		h.supersede(earlier.identity)
	}
	h.viewer = s
	h.server.running.Add(1)
	h.mu.Unlock()
	defer h.server.running.Done()
	defer func() {
		h.mu.Lock()
		if h.viewer == s {
			h.viewer = nil
		}
		h.mu.Unlock()
	}()
	switch {
	case resumed:
		earlier.drop()
		<-earlier.done
	case earlier != nil:
		earlier.finish(replacedMessage{Type: "replaced"}, closeReplaced)
		<-earlier.done
	}
	s.run()
}

type unitRecord struct {
	composite int64
	rtp       uint32
	geometry  geometry
}

type geometry struct {
	source media.Rect
	width  int
	height int
	ratio  float64
}

type pendingStill struct {
	still   media.Still
	payload []byte
}

type pendingJPEG struct {
	frame   media.JPEG
	payload []byte
}

type session struct {
	handoff   *handoff
	identity  string
	addresses []netip.Addr
	peer      *apitype.WhoIsResponse
	ws        *websocket.Conn
	ctx       context.Context
	cancel    context.CancelFunc
	done      chan struct{}

	mu         sync.Mutex
	transport  string
	rtc        *rtc.Session
	remote     string
	answered   []string
	connected  bool
	stillChan  *webrtc.DataChannel
	control    *webrtc.DataChannel
	units      []unitRecord
	still      *pendingStill
	jpeg       *pendingJPEG
	wake       chan struct{}
	finishOnce sync.Once
}

func (s *session) server() *Server { return s.handoff.server }

func (s *session) run() {
	defer close(s.done)
	defer s.cancel()
	defer s.teardown()
	open := s.handoff.open
	frames := s.handoff.framesOnly()
	s.write(handoffMessage{
		Type: "handoff", Site: open.Site, Reason: open.Reason, NamedKeys: open.NamedKeys,
		PathPoints: open.PathPoints, ConnectMS: ConnectBound.Milliseconds(),
		RestartMS: RestartAfter.Milliseconds(), StillBytes: StillChunkBytes, Frames: frames != "",
	})
	if frames != "" {
		s.fallBack(frames)
	}
	go s.deliver()
	go s.reportPath()
	for {
		kind, data, err := s.ws.Read(s.ctx)
		if err != nil {
			return
		}
		if kind != websocket.MessageText {
			s.ws.Close(websocket.StatusUnsupportedData, "")
			return
		}
		var message viewerMessage
		if json.Unmarshal(data, &message) != nil {
			continue
		}
		s.signal(message)
	}
}

func (s *session) signal(message viewerMessage) {
	switch message.Type {
	case "offer":
		if message.SDP != "" && s.mode() != TransportWebSocket {
			s.offer(message.SDP)
		}
	case "ping":
		s.write(pongMessage{Type: "pong"})
	case "fallback":
		if message.Reason == FallbackNoCandidates || message.Reason == FallbackICETimeout {
			s.fallBack(message.Reason)
		}
	case "input":
		if s.mode() == TransportWebSocket && len(message.Message) <= messageBytes {
			s.forward("input", message.Message)
		}
	case "report":
		if s.mode() == TransportWebSocket && len(message.Message) <= messageBytes {
			s.forward("report", message.Message)
		}
	}
}

func (s *session) mode() string {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.transport
}

func (s *session) forward(kind string, message []byte) {
	s.server().send(Input{Type: kind, Handoff: s.handoff.id(), Message: string(message)})
}

func (s *session) offer(sdp string) {
	ctx, cancel := context.WithTimeout(s.ctx, answerTimeout)
	defer cancel()
	description := webrtc.SessionDescription{Type: webrtc.SDPTypeOffer, SDP: sdp}
	fingerprint := remoteFingerprint(sdp)
	s.mu.Lock()
	existing := s.rtc
	held := existing != nil && fingerprint != "" && s.remote == fingerprint
	dropped := !held && fingerprint != "" && slices.Contains(s.answered, fingerprint)
	s.mu.Unlock()
	switch {
	case held:
		answer, err := s.server().config.Engine.Restart(ctx, existing, description)
		if err == nil {
			s.write(answerMessage{Type: "answer", SDP: answer.SDP, Fingerprint: fingerprint})
		}
		return
	case dropped:
		s.write(peerGoneMessage{Type: "peer_gone", Fingerprint: fingerprint})
		return
	}
	h := s.handoff
	h.mu.Lock()
	caps := h.caps.rtc()
	h.mu.Unlock()
	session, answer, err := s.server().config.Engine.Answer(ctx, description, s.addresses, rtc.SessionOptions{
		OnChannel: s.channel,
		Media: &rtc.Media{
			Profile:    h.profile,
			Caps:       caps,
			OnKeyframe: func() { s.server().send(Keyframe{Type: "keyframe", Handoff: h.id()}) },
			OnBitrate:  s.bitrate,
			OnFrameRate: func(fps int) {
				s.server().send(FrameRate{Type: "frame_rate", Handoff: h.id(), MaxFPS: fps})
			},
		},
	})
	if err != nil {
		s.server().config.Logf("cannot answer a viewer's offer: %v", err)
		return
	}
	s.mu.Lock()
	if s.transport == TransportWebSocket || s.ctx.Err() != nil {
		s.mu.Unlock()
		session.Close()
		return
	}
	previous, wasConnected := s.rtc, s.connected
	s.rtc, s.remote, s.connected, s.stillChan, s.control, s.units = session, fingerprint, false, nil, nil, nil
	s.transport = ""
	s.answered = append(s.answered, fingerprint)
	if len(s.answered) > maxAnswered {
		s.answered = slices.Delete(s.answered, 0, len(s.answered)-maxAnswered)
	}
	s.mu.Unlock()
	if previous != nil {
		go previous.Close()
		if wasConnected {
			s.server().send(Viewer{Type: "viewer_gone", Handoff: s.handoff.id()})
		}
	}
	session.Peer.OnConnectionStateChange(func(state webrtc.PeerConnectionState) { s.peerState(session, state) })
	s.write(answerMessage{Type: "answer", SDP: answer.SDP, Fingerprint: fingerprint})
}

func remoteFingerprint(sdp string) string {
	for line := range strings.Lines(sdp) {
		if value, found := strings.CutPrefix(strings.TrimSpace(line), "a=fingerprint:"); found {
			return strings.ToLower(strings.TrimSpace(value))
		}
	}
	return ""
}

func (s *session) bitrate(bitrate int) {
	h := s.handoff
	h.mu.Lock()
	bitrate = h.caps.rtc().Clamp(bitrate)
	h.mu.Unlock()
	s.server().send(Bitrate{Type: "bitrate", Handoff: h.id(), Bitrate: bitrate})
}

func (s *session) peerState(session *rtc.Session, state webrtc.PeerConnectionState) {
	s.mu.Lock()
	if s.rtc != session {
		s.mu.Unlock()
		return
	}
	starting := state == webrtc.PeerConnectionStateConnected && !s.connected
	stopping := state == webrtc.PeerConnectionStateFailed || state == webrtc.PeerConnectionStateClosed
	wasConnected := s.connected
	remote := s.remote
	switch {
	case starting:
		s.connected = true
		s.transport = TransportWebRTC
	case stopping:
		s.rtc, s.remote, s.connected, s.stillChan, s.control, s.units = nil, "", false, nil, nil, nil
		s.transport = ""
	}
	s.mu.Unlock()
	switch {
	case starting:
		s.server().send(Viewer{Type: "viewer", Handoff: s.handoff.id(), Transport: TransportWebRTC})
	case stopping:
		go session.Close()
		go s.write(peerGoneMessage{Type: "peer_gone", Fingerprint: remote})
		if wasConnected {
			s.server().send(Viewer{Type: "viewer_gone", Handoff: s.handoff.id()})
		}
	}
}

func (s *session) fallBack(reason string) {
	s.mu.Lock()
	if s.transport == TransportWebSocket {
		s.mu.Unlock()
		return
	}
	previous := s.rtc
	s.rtc, s.remote, s.connected, s.stillChan, s.control = nil, "", false, nil, nil
	s.transport = TransportWebSocket
	s.mu.Unlock()
	if previous != nil {
		previous.Close()
	}
	id := s.handoff.id()
	s.server().send(Fallback{Type: "fallback", Handoff: id, Reason: reason})
	s.server().send(Viewer{Type: "viewer", Handoff: id, Transport: TransportWebSocket})
}

func reliable(channel *webrtc.DataChannel) bool {
	return channel.Ordered() && channel.MaxRetransmits() == nil && channel.MaxPacketLifeTime() == nil
}

func (s *session) channel(channel *webrtc.DataChannel) {
	if !reliable(channel) {
		channel.Close()
		return
	}
	switch channel.Label() {
	case "input", "control":
		kind := map[string]string{"input": "input", "control": "report"}[channel.Label()]
		channel.OnMessage(func(message webrtc.DataChannelMessage) {
			if message.IsString && len(message.Data) <= messageBytes && json.Valid(message.Data) {
				s.forward(kind, message.Data)
			}
		})
		if channel.Label() == "control" {
			s.mu.Lock()
			s.control = channel
			s.mu.Unlock()
		}
	case "still":
		channel.SetBufferedAmountLowThreshold(stillLowWater)
		channel.OnBufferedAmountLow(s.poke)
		channel.OnOpen(s.poke)
		s.mu.Lock()
		s.stillChan = channel
		s.mu.Unlock()
	default:
		channel.Close()
	}
}

func (s *session) unit(unit media.Unit, payload []byte) {
	s.mu.Lock()
	session := s.rtc
	ready := s.connected && session != nil && session.Video != nil
	s.mu.Unlock()
	if !ready {
		return
	}
	written, err := session.Video.WriteUnit(unit.TimestampUS, unit.Profile, unit.Key, payload)
	if errors.Is(err, rtc.ErrProfileMismatch) {
		s.server().send(Keyframe{Type: "keyframe", Handoff: s.handoff.id()})
		return
	}
	if err != nil || !written.Sent {
		return
	}
	shape := geometry{unit.Source, unit.Width, unit.Height, unit.PixelRatio}
	s.mu.Lock()
	changed := len(s.units) == 0 || s.units[len(s.units)-1].geometry != shape
	s.units = append(s.units, unitRecord{unit.Composite, written.RTPTimestamp, shape})
	if len(s.units) > unitHistory {
		s.units = s.units[len(s.units)-unitHistory:]
	}
	s.mu.Unlock()
	if changed {
		s.sendControl(geometryMessage{
			Type: "geometry", RTP: written.RTPTimestamp, Source: mediaRect(shape.source),
			Frame: frameSize{shape.width, shape.height}, PixelRatio: shape.ratio,
		})
	}
	s.poke()
}

func (s *session) queueStill(still media.Still, payload []byte) {
	s.mu.Lock()
	s.still = &pendingStill{still, payload}
	s.mu.Unlock()
	s.poke()
}

func (s *session) queueJPEG(frame media.JPEG, payload []byte) {
	s.mu.Lock()
	if s.transport != TransportWebSocket {
		s.mu.Unlock()
		return
	}
	s.jpeg = &pendingJPEG{frame, payload}
	s.mu.Unlock()
	s.poke()
}

func (s *session) poke() {
	select {
	case s.wake <- struct{}{}:
	default:
	}
}

func (s *session) deliver() {
	for {
		select {
		case <-s.ctx.Done():
			return
		case <-s.wake:
		}
		if frame := s.takeJPEG(); frame != nil {
			s.sendJPEG(frame)
		}
		if still, channel, record := s.takeStill(); still != nil {
			s.sendStill(channel, still, record)
		}
	}
}

func (s *session) takeJPEG() *pendingJPEG {
	s.mu.Lock()
	defer s.mu.Unlock()
	frame := s.jpeg
	s.jpeg = nil
	return frame
}

func (s *session) takeStill() (*pendingStill, *webrtc.DataChannel, unitRecord) {
	s.mu.Lock()
	defer s.mu.Unlock()
	channel := s.stillChan
	if s.still == nil || channel == nil || channel.ReadyState() != webrtc.DataChannelStateOpen ||
		channel.BufferedAmount() > stillLowWater {
		return nil, nil, unitRecord{}
	}
	for i := len(s.units) - 1; i >= 0; i-- {
		if s.units[i].composite <= s.still.still.Composite {
			still := s.still
			s.still = nil
			return still, channel, s.units[i]
		}
	}
	return nil, nil, unitRecord{}
}

func (s *session) sendJPEG(frame *pendingJPEG) {
	message := make([]byte, jpegFrameHeader, jpegFrameHeader+len(frame.payload))
	binary.BigEndian.PutUint32(message[0:4], uint32(frame.frame.Width))
	binary.BigEndian.PutUint32(message[4:8], uint32(frame.frame.Height))
	message = append(message, frame.payload...)
	ctx, cancel := context.WithTimeout(s.ctx, writeTimeout)
	defer cancel()
	s.ws.Write(ctx, websocket.MessageBinary, message)
}

func (s *session) sendStill(channel *webrtc.DataChannel, still *pendingStill, record unitRecord) {
	header, _ := json.Marshal(stillMessage{
		Type: "still", Composite: still.still.Composite, RTP: record.rtp,
		X: still.still.X, Y: still.still.Y, Width: still.still.Width, Height: still.still.Height,
		Bytes:      len(still.payload),
		Source:     mediaRect(record.geometry.source),
		Frame:      frameSize{Width: record.geometry.width, Height: record.geometry.height},
		PixelRatio: still.still.PixelRatio,
	})
	if channel.SendText(string(header)) != nil {
		return
	}
	for start := 0; start < len(still.payload); start += StillChunkBytes {
		end := min(start+StillChunkBytes, len(still.payload))
		if channel.Send(still.payload[start:end]) != nil {
			return
		}
	}
}

func (s *session) reportPath() {
	ticker := time.NewTicker(pathInterval)
	defer ticker.Stop()
	for {
		ctx, cancel := context.WithTimeout(s.ctx, pathQueryTimeout)
		path := s.server().config.Path(ctx, s.peer)
		cancel()
		s.sendControl(pathMessage{Type: "path", Path: path})
		select {
		case <-s.ctx.Done():
			return
		case <-ticker.C:
		}
	}
}

func (s *session) sendControl(message any) {
	s.mu.Lock()
	control := s.control
	transport := s.transport
	s.mu.Unlock()
	if control != nil && control.ReadyState() == webrtc.DataChannelStateOpen && transport == TransportWebRTC {
		data, _ := json.Marshal(message)
		control.SendText(string(data))
		return
	}
	s.write(message)
}

func (s *session) write(message any) {
	data, err := json.Marshal(message)
	if err != nil {
		return
	}
	ctx, cancel := context.WithTimeout(context.Background(), writeTimeout)
	defer cancel()
	s.ws.Write(ctx, websocket.MessageText, data)
}

func (s *session) finish(last any, code websocket.StatusCode) {
	s.finishOnce.Do(func() {
		s.mu.Lock()
		control := s.control
		s.mu.Unlock()
		if control != nil && control.ReadyState() == webrtc.DataChannelStateOpen {
			data, _ := json.Marshal(last)
			control.SendText(string(data))
		}
		s.write(last)
		s.ws.Close(code, "")
		s.cancel()
	})
}

func (s *session) drop() {
	s.finishOnce.Do(func() {
		s.ws.CloseNow()
		s.cancel()
	})
}

func (s *session) teardown() {
	s.mu.Lock()
	session := s.rtc
	s.rtc, s.connected, s.stillChan, s.control = nil, false, nil, nil
	s.mu.Unlock()
	if session != nil {
		session.Close()
	}
	s.ws.CloseNow()
	s.server().send(Viewer{Type: "viewer_gone", Handoff: s.handoff.id()})
}
