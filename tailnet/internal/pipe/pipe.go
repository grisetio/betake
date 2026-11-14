package pipe

import (
	"bufio"
	"encoding/binary"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"sync"
)

const (
	kindMessage   = 1
	kindBinary    = 2
	headerBytes   = 5
	MaxFrameBytes = 64 << 20
)

var ErrTooLarge = errors.New("a pipe frame is too large")

type Frame struct {
	Header  json.RawMessage
	Payload []byte
	Binary  bool
}

func (f Frame) Type() string {
	var kind struct {
		Type string `json:"type"`
	}
	json.Unmarshal(f.Header, &kind)
	return kind.Type
}

type Conn struct {
	reader *bufio.Reader
	writer io.Writer
	mu     sync.Mutex
}

func New(rw io.ReadWriter) *Conn {
	return &Conn{reader: bufio.NewReaderSize(rw, 64<<10), writer: rw}
}

func (c *Conn) Read() (Frame, error) {
	var head [headerBytes]byte
	if _, err := io.ReadFull(c.reader, head[:]); err != nil {
		return Frame{}, err
	}
	length := binary.BigEndian.Uint32(head[:4])
	if length > MaxFrameBytes {
		return Frame{}, ErrTooLarge
	}
	body := make([]byte, length)
	if _, err := io.ReadFull(c.reader, body); err != nil {
		return Frame{}, err
	}
	switch head[4] {
	case kindMessage:
		if !json.Valid(body) {
			return Frame{}, errors.New("a pipe message is not JSON")
		}
		return Frame{Header: body}, nil
	case kindBinary:
		if len(body) < 4 {
			return Frame{}, errors.New("a binary pipe frame has no header")
		}
		size := binary.BigEndian.Uint32(body[:4])
		if uint64(size) > uint64(len(body)-4) || !json.Valid(body[4:4+size]) {
			return Frame{}, errors.New("a binary pipe frame header is invalid")
		}
		return Frame{Header: body[4 : 4+size], Payload: body[4+size:], Binary: true}, nil
	}
	return Frame{}, fmt.Errorf("a pipe frame has unknown kind %d", head[4])
}

func (c *Conn) Send(message any) error {
	body, err := json.Marshal(message)
	if err != nil {
		return err
	}
	return c.write(kindMessage, body)
}

func (c *Conn) SendBinary(header any, payload []byte) error {
	head, err := json.Marshal(header)
	if err != nil {
		return err
	}
	body := make([]byte, 4, 4+len(head)+len(payload))
	binary.BigEndian.PutUint32(body, uint32(len(head)))
	body = append(append(body, head...), payload...)
	return c.write(kindBinary, body)
}

func (c *Conn) write(kind byte, body []byte) error {
	if len(body) > MaxFrameBytes {
		return ErrTooLarge
	}
	frame := make([]byte, headerBytes, headerBytes+len(body))
	binary.BigEndian.PutUint32(frame, uint32(len(body)))
	frame[4] = kind
	frame = append(frame, body...)
	c.mu.Lock()
	defer c.mu.Unlock()
	_, err := c.writer.Write(frame)
	return err
}
