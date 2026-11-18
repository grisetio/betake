package rtctest

import (
	"testing"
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
