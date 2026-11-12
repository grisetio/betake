package serve_test

import (
	"context"
	"encoding/json"
	"net"
	"strings"
	"testing"
	"time"

	"tailscale.com/ipn"
	"tailscale.com/ipn/ipnstate"
	"tailscale.com/types/views"

	"live-web/tailnet/internal/pipe"
	"live-web/tailnet/internal/serve"
)

const signInURL = "https://login.example.test/a/0123456789"

func status(backend string, configure func(*ipnstate.Status)) *ipnstate.Status {
	result := &ipnstate.Status{
		BackendState:   backend,
		AuthURL:        signInURL,
		CurrentTailnet: &ipnstate.TailnetStatus{MagicDNSEnabled: true},
		CertDomains:    []string{"view." + domain},
		Self:           &ipnstate.PeerStatus{DNSName: "view." + domain + "."},
	}
	if configure != nil {
		configure(result)
	}
	return result
}

func TestNodeOfReportsStateTagsAndExpiryButNeverTheSignInLink(t *testing.T) {
	expiry := time.Date(2026, 11, 26, 9, 30, 15, 500, time.FixedZone("CET", 3600))
	cases := []struct {
		name   string
		status *ipnstate.Status
		state  serve.NodeState
		tagged bool
		serves bool
		final  bool
	}{
		{"running", status(ipn.Running.String(), nil), serve.NodeRunning, false, true, false},
		{"without MagicDNS", status(ipn.Running.String(), func(s *ipnstate.Status) { s.CurrentTailnet.MagicDNSEnabled = false }), serve.NodeNeedsSetup, false, false, true},
		{"without certificates", status(ipn.Running.String(), func(s *ipnstate.Status) { s.CertDomains = nil }), serve.NodeNeedsSetup, false, false, true},
		{"needs login", status(ipn.NeedsLogin.String(), nil), serve.NodeNeedsLogin, false, false, true},
		{"needs approval", status(ipn.NeedsMachineAuth.String(), nil), serve.NodeNeedsLogin, false, false, true},
		{"stopped", status(ipn.Stopped.String(), nil), serve.NodeOffline, false, false, false},
		{"starting", status(ipn.Starting.String(), nil), serve.NodeStarting, false, false, false},
		{"no state", status(ipn.NoState.String(), nil), serve.NodeStarting, false, false, false},
		{"no status", nil, serve.NodeStarting, false, false, false},
		{"tagged", status(ipn.Running.String(), func(s *ipnstate.Status) {
			tags := views.SliceOf([]string{"tag:server"})
			s.Self.Tags = &tags
		}), serve.NodeRunning, true, false, true},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			report := serve.NodeOf(c.status, true)
			if report.Type != "node" || report.State != c.state || report.Tagged != c.tagged || !report.Registered {
				t.Fatalf("report = %+v", report)
			}
			if report.Serves() != c.serves || report.Final() != c.final {
				t.Fatalf("serves %v final %v", report.Serves(), report.Final())
			}
			encoded, _ := json.Marshal(report)
			if strings.Contains(string(encoded), "login.example.test") {
				t.Fatalf("the report carries the sign-in link: %s", encoded)
			}
		})
	}
	report := serve.NodeOf(status(ipn.Running.String(), func(s *ipnstate.Status) { s.Self.KeyExpiry = &expiry }), false)
	encoded, _ := json.Marshal(report)
	if want := `{"type":"node","state":"running","tagged":false,"key_expiry":"2026-11-26T08:30:15Z","registered":false}`; string(encoded) != want {
		t.Fatalf("report = %s, want %s", encoded, want)
	}
	if serve.HostOf(status(ipn.Running.String(), nil)) != "view."+domain {
		t.Fatal("the host keeps its trailing dot")
	}
}

type statuses []*ipnstate.Status

func (s *statuses) StatusWithoutPeers(context.Context) (*ipnstate.Status, error) {
	next := (*s)[0]
	if len(*s) > 1 {
		*s = (*s)[1:]
	}
	return next, nil
}

func TestAwaitNodeReportsEachChangeUntilTheNodeServesOrNeedsThePerson(t *testing.T) {
	for _, c := range []struct {
		last  string
		state serve.NodeState
	}{
		{ipn.Running.String(), serve.NodeRunning},
		{ipn.NeedsLogin.String(), serve.NodeNeedsLogin},
	} {
		t.Run(string(c.state), func(t *testing.T) {
			source := statuses{
				status(ipn.NoState.String(), nil),
				status(ipn.Starting.String(), nil),
				status(ipn.Starting.String(), nil),
				status(c.last, nil),
			}
			helperEnd, brokerEnd := net.Pipe()
			defer brokerEnd.Close()
			frames, _ := serve.Receive(pipe.New(brokerEnd))
			report, err := serve.AwaitNode(context.Background(), &source, pipe.New(helperEnd), time.Millisecond)
			helperEnd.Close()
			if err != nil || report.State != c.state {
				t.Fatalf("report %+v, %v", report, err)
			}
			var states []string
			for frame := range frames {
				var message serve.Node
				json.Unmarshal(frame.Header, &message)
				states = append(states, string(message.State))
				if strings.Contains(string(frame.Header), "login.example.test") {
					t.Fatalf("the broker got the sign-in link: %s", frame.Header)
				}
			}
			if want := []string{"starting", string(c.state)}; strings.Join(states, ",") != strings.Join(want, ",") {
				t.Fatalf("states = %v, want %v", states, want)
			}
		})
	}
}
