package rtctest

import (
	"errors"
	"fmt"
	"runtime"
	"strings"
	"testing"
	"testing/synctest"
	"time"

	"github.com/pion/webrtc/v4"
)

func TestAnUnreadGatheringDoesNotBlockTheNext(t *testing.T) {
	viewer := New(t, Options{})
	offer := viewer.Offer(t, false)
	<-webrtc.GatheringCompletePromise(viewer.Peer)
	answerer, err := webrtc.NewPeerConnection(webrtc.Configuration{})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { answerer.Close() })
	if err := answerer.SetRemoteDescription(offer); err != nil {
		t.Fatal(err)
	}
	answer, err := answerer.CreateAnswer(nil)
	if err != nil {
		t.Fatal(err)
	}
	if err := answerer.SetLocalDescription(answer); err != nil {
		t.Fatal(err)
	}
	if err := viewer.Peer.SetRemoteDescription(answer); err != nil {
		t.Fatal(err)
	}
	restarted := make(chan error, 1)
	go func() {
		for range 3 {
			offer, err := viewer.Peer.CreateOffer(&webrtc.OfferOptions{ICERestart: true})
			if err == nil {
				err = viewer.Peer.SetLocalDescription(offer)
			}
			if err == nil {
				<-webrtc.GatheringCompletePromise(viewer.Peer)
				err = viewer.Peer.SetRemoteDescription(*answerer.LocalDescription())
			}
			if err != nil {
				restarted <- err
				return
			}
		}
		restarted <- nil
	}()
	select {
	case err := <-restarted:
		if err != nil {
			t.Fatal(err)
		}
	case <-time.After(10 * time.Second):
		t.Fatal("a restart waited for an earlier gathering to be read")
	}
	<-webrtc.GatheringCompletePromise(viewer.Peer)
	select {
	case candidates := <-viewer.Candidates:
		if len(candidates) == 0 {
			t.Fatal("the last restart gathered no candidates")
		}
	case <-time.After(10 * time.Second):
		t.Fatal("the last restart's candidates were not reported")
	}
}

type failures struct {
	testing.TB
	message string
}

func (f *failures) Helper() {}

func (f *failures) Fatalf(format string, args ...any) {
	f.message = fmt.Sprintf(format, args...)
	runtime.Goexit()
}

func within(step string, call func() error) (string, time.Duration) {
	recorded := &failures{}
	var waited time.Duration
	finished := make(chan struct{})
	go func() {
		defer close(finished)
		start := time.Now()
		defer func() { waited = time.Since(start) }()
		Within(recorded, step, call)
	}()
	<-finished
	return recorded.message, waited
}

func stuckStep(release chan struct{}) error {
	<-release
	return nil
}

func TestAStepThatDoesNotReturnFailsAtItsBoundNamingTheStepAndWhereItIsStuck(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		release := make(chan struct{})
		defer close(release)
		message, waited := within("the stuck step", func() error { return stuckStep(release) })
		if waited != StepBound {
			t.Fatalf("failed after %v, want %v", waited, StepBound)
		}
		if !strings.HasPrefix(message, fmt.Sprintf("the stuck step did not return within %v\n", StepBound)) ||
			!strings.Contains(message, "rtctest.stuckStep") {
			t.Fatalf("message = %q", message)
		}
	})
}

func TestAStepThatReturnsAnErrorFailsAtOnceWithIt(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		message, waited := within("the refused step", func() error { return errors.New("refused") })
		if waited != 0 || message != "the refused step: refused" {
			t.Fatalf("failed after %v with %q", waited, message)
		}
	})
}

func TestAStepThatReturnsPassesAtOnce(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		message, waited := within("the quick step", func() error { return nil })
		if waited != 0 || message != "" {
			t.Fatalf("failed after %v with %q", waited, message)
		}
	})
}
