//go:build viewbench

package main

import (
	"bufio"
	"encoding/binary"
	"encoding/json"
	"io"
	"strconv"
	"strings"
	"sync"
	"time"

	"betake/tailnet/internal/shape"
)

const (
	stunMagicCookie   = 0x2112A442
	stunHeaderBytes   = 20
	stunUseCandidate  = 0x0025
	dtlsHeaderBytes   = 13
	dtlsHandshakeType = 22
)

var stunClasses = map[uint16]string{0x0000: "request", 0x0010: "indication", 0x0100: "success", 0x0110: "error"}

var dtlsContent = map[byte]string{20: "ccs", 21: "alert", 22: "hs", 23: "app"}

var dtlsHandshakes = map[byte]string{
	0: "hello_request", 1: "client_hello", 2: "server_hello", 3: "hello_verify", 4: "ticket",
	11: "certificate", 12: "server_key_exchange", 13: "certificate_request", 14: "server_hello_done",
	15: "certificate_verify", 16: "client_key_exchange", 20: "finished",
}

var verdictNames = map[shape.Verdict]string{shape.LostAtRandom: "lost", shape.DroppedAtQueue: "queue", shape.Blackholed: "dark"}

func datagramKind(data []byte) string {
	switch {
	case len(data) >= stunHeaderBytes && data[0] < 4 && binary.BigEndian.Uint32(data[4:8]) == stunMagicCookie:
		return stunKind(data)
	case len(data) >= dtlsHeaderBytes && data[0] >= 20 && data[0] <= 63:
		return dtlsKind(data)
	case len(data) >= 2 && data[0] >= 128 && data[0] <= 191:
		if data[1] >= 192 && data[1] <= 223 {
			return "rtcp"
		}
		return "rtp"
	}
	return "other"
}

func stunKind(data []byte) string {
	kind := "stun:" + stunClasses[binary.BigEndian.Uint16(data[0:2])&0x0110]
	length := int(binary.BigEndian.Uint16(data[2:4]))
	attributes := data[stunHeaderBytes:min(len(data), stunHeaderBytes+length)]
	for len(attributes) >= 4 {
		attribute := binary.BigEndian.Uint16(attributes[0:2])
		size := int(binary.BigEndian.Uint16(attributes[2:4]))
		if attribute == stunUseCandidate {
			return kind + "+use"
		}
		skip := 4 + (size+3)/4*4
		if skip > len(attributes) {
			break
		}
		attributes = attributes[skip:]
	}
	return kind
}

func dtlsKind(data []byte) string {
	var records []string
	for len(data) >= dtlsHeaderBytes {
		content, known := dtlsContent[data[0]]
		if !known {
			content = "type" + strconv.Itoa(int(data[0]))
		}
		epoch := binary.BigEndian.Uint16(data[3:5])
		length := int(binary.BigEndian.Uint16(data[11:13]))
		body := data[dtlsHeaderBytes:min(len(data), dtlsHeaderBytes+length)]
		switch {
		case data[0] == dtlsHandshakeType && epoch == 0 && len(body) > 0:
			content += ":" + dtlsHandshakes[body[0]]
		case epoch > 0 && data[0] != 23:
			content += ":e" + strconv.Itoa(int(epoch))
		}
		records = append(records, content)
		data = data[min(len(data), dtlsHeaderBytes+length):]
	}
	return "dtls:" + strings.Join(records, ",")
}

type datagramLine struct {
	At      float64 `json:"t"`
	Arrive  float64 `json:"arrive,omitempty"`
	Up      bool    `json:"up"`
	Verdict string  `json:"verdict,omitempty"`
	Bytes   int     `json:"bytes"`
	Kind    string  `json:"kind"`
}

type datagramTrace struct {
	mu      sync.Mutex
	buffer  *bufio.Writer
	encoder *json.Encoder
}

func newDatagramTrace(into io.Writer) *datagramTrace {
	buffer := bufio.NewWriterSize(into, 1<<16)
	return &datagramTrace{buffer: buffer, encoder: json.NewEncoder(buffer)}
}

func milliseconds(at time.Time) float64 {
	return float64(at.UnixMicro()) / 1000
}

func (d *datagramTrace) observe(datagram shape.Datagram) {
	line := datagramLine{
		At: milliseconds(datagram.At), Up: datagram.Inbound, Verdict: verdictNames[datagram.Verdict],
		Bytes: len(datagram.Data), Kind: datagramKind(datagram.Data),
	}
	if datagram.Verdict == shape.Delivered {
		line.Arrive = milliseconds(datagram.Arrive)
	}
	d.mu.Lock()
	d.encoder.Encode(line)
	d.mu.Unlock()
}

func (d *datagramTrace) flush() {
	d.mu.Lock()
	d.buffer.Flush()
	d.mu.Unlock()
}
