package main

import (
	"errors"
	"testing"

	"tailscale.com/ipn"
)

func TestSignInState(t *testing.T) {
	cases := []struct {
		backend string
		ready   bool
		err     error
	}{
		{ipn.Running.String(), true, nil},
		{ipn.NeedsLogin.String(), false, errNeedsSignIn},
		{ipn.NeedsMachineAuth.String(), false, errNeedsSignIn},
		{ipn.Starting.String(), false, nil},
		{ipn.NoState.String(), false, nil},
	}
	for _, c := range cases {
		ready, err := signInState(c.backend)
		if ready != c.ready || !errors.Is(err, c.err) {
			t.Fatalf("signInState(%q) = %v, %v; want %v, %v", c.backend, ready, err, c.ready, c.err)
		}
	}
}

func TestTheBuildHoldsNoTailscaleListenerOnTheHost(t *testing.T) {
	if err := requireQuietBuild(); err != nil {
		t.Fatal(err)
	}
}
