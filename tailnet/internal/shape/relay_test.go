package shape_test

import (
	"bufio"
	"net"
	"testing"
	"testing/synctest"
	"time"

	"betake/tailnet/internal/shape"
)

func echoServer() *pipeListener {
	listener := newPipeListener()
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

func relayFor(up, down time.Duration) (*shape.Relay, *pipeListener, func()) {
	target := echoServer()
	front := newPipeListener()
	relay := shape.NewDelayedRelayVia(front, target.Dial, up, down)
	return relay, front, func() { relay.Close(); target.Close() }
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
	synctest.Test(t, func(t *testing.T) {
		relay, front, stop := relayFor(0, 0)
		defer stop()
		conn, err := front.Dial()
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
	})
}

func TestAStallHoldsBytesUntilItEnds(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		relay, front, stop := relayFor(0, 0)
		defer stop()
		conn, err := front.Dial()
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
		if waited := time.Since(started); waited != 300*time.Millisecond {
			t.Fatalf("bytes crossed a 300 ms stall after %v", waited)
		}
	})
}

func TestAResetAbortsEveryConnectionButAcceptsNewOnes(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		relay, front, stop := relayFor(0, 0)
		defer stop()
		conn, err := front.Dial()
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
		fresh, err := front.Dial()
		if err != nil {
			t.Fatal(err)
		}
		defer fresh.Close()
		if err := exchange(fresh, time.Second); err != nil {
			t.Fatal(err)
		}
	})
}

func TestADelayedRelayAddsAHandshakeAndAOneWayDelayEachWay(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		_, front, stop := relayFor(40*time.Millisecond, 60*time.Millisecond)
		defer stop()
		conn, err := front.Dial()
		if err != nil {
			t.Fatal(err)
		}
		defer conn.Close()
		started := time.Now()
		if err := exchange(conn, 2*time.Second); err != nil {
			t.Fatal(err)
		}
		if first := time.Since(started); first != 200*time.Millisecond {
			t.Fatalf("the first exchange took %v, want a 100 ms handshake plus a 100 ms round trip", first)
		}
		started = time.Now()
		if err := exchange(conn, 2*time.Second); err != nil {
			t.Fatal(err)
		}
		if next := time.Since(started); next != 100*time.Millisecond {
			t.Fatalf("a later exchange took %v, want a 100 ms round trip", next)
		}
	})
}
