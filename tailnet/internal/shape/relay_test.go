package shape_test

import (
	"bufio"
	"net"
	"testing"
	"time"

	"betake/tailnet/internal/shape"
)

func echoServer(t *testing.T) net.Listener {
	t.Helper()
	listener, err := net.Listen("tcp4", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	go func() {
		for {
			conn, err := listener.Accept()
			if err != nil {
				return
			}
			go func() {
				defer conn.Close()
				reader := bufio.NewReader(conn)
				for {
					line, err := reader.ReadString('\n')
					if err != nil {
						return
					}
					conn.Write([]byte(line))
				}
			}()
		}
	}()
	return listener
}

func relayFor(t *testing.T) (*shape.Relay, func()) {
	t.Helper()
	target := echoServer(t)
	front, err := net.Listen("tcp4", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	relay := shape.NewRelay(front, target.Addr().String())
	return relay, func() { relay.Close(); target.Close() }
}

func exchange(conn net.Conn, within time.Duration) error {
	conn.SetDeadline(time.Now().Add(within))
	if _, err := conn.Write([]byte("hi\n")); err != nil {
		return err
	}
	_, err := bufio.NewReader(conn).ReadString('\n')
	return err
}

func TestTheRelayCarriesBytesAndCountsConnections(t *testing.T) {
	relay, stop := relayFor(t)
	defer stop()
	conn, err := net.Dial("tcp4", relay.Addr().String())
	if err != nil {
		t.Fatal(err)
	}
	defer conn.Close()
	if err := exchange(conn, time.Second); err != nil {
		t.Fatal(err)
	}
	if got := len(relay.Accepted()); got != 1 {
		t.Fatalf("accepted %d connections, want 1", got)
	}
}

func TestAStallHoldsBytesUntilItEnds(t *testing.T) {
	relay, stop := relayFor(t)
	defer stop()
	conn, err := net.Dial("tcp4", relay.Addr().String())
	if err != nil {
		t.Fatal(err)
	}
	defer conn.Close()
	if err := exchange(conn, time.Second); err != nil {
		t.Fatal(err)
	}
	relay.Stall(300 * time.Millisecond)
	started := time.Now()
	if err := exchange(conn, 2*time.Second); err != nil {
		t.Fatal(err)
	}
	if waited := time.Since(started); waited < 250*time.Millisecond {
		t.Fatalf("bytes crossed a stall after %v", waited)
	}
}

func TestAResetAbortsEveryConnectionButAcceptsNewOnes(t *testing.T) {
	relay, stop := relayFor(t)
	defer stop()
	conn, err := net.Dial("tcp4", relay.Addr().String())
	if err != nil {
		t.Fatal(err)
	}
	defer conn.Close()
	if err := exchange(conn, time.Second); err != nil {
		t.Fatal(err)
	}
	if aborted := relay.Reset(); aborted != 1 {
		t.Fatalf("reset %d connections, want 1", aborted)
	}
	if err := exchange(conn, time.Second); err == nil {
		t.Fatal("a reset connection still carried bytes")
	}
	fresh, err := net.Dial("tcp4", relay.Addr().String())
	if err != nil {
		t.Fatal(err)
	}
	defer fresh.Close()
	if err := exchange(fresh, time.Second); err != nil {
		t.Fatal(err)
	}
}

func TestADelayedRelayAddsAHandshakeAndAOneWayDelayEachWay(t *testing.T) {
	target := echoServer(t)
	defer target.Close()
	front, err := net.Listen("tcp4", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	relay := shape.NewDelayedRelay(front, target.Addr().String(), 40*time.Millisecond, 60*time.Millisecond)
	defer relay.Close()
	conn, err := net.Dial("tcp4", relay.Addr().String())
	if err != nil {
		t.Fatal(err)
	}
	defer conn.Close()
	started := time.Now()
	if err := exchange(conn, 2*time.Second); err != nil {
		t.Fatal(err)
	}
	if first := time.Since(started); first < 200*time.Millisecond || first > 400*time.Millisecond {
		t.Fatalf("the first exchange took %v, want a 100 ms handshake plus a 100 ms round trip", first)
	}
	started = time.Now()
	if err := exchange(conn, 2*time.Second); err != nil {
		t.Fatal(err)
	}
	if next := time.Since(started); next < 100*time.Millisecond || next > 250*time.Millisecond {
		t.Fatalf("a later exchange took %v, want a 100 ms round trip", next)
	}
}
