//go:build viewbench

package main

import (
	"encoding/binary"
	"encoding/json"
	"maps"
	"math"
	"net"
	"os"
	"slices"
	"sync"
	"time"

	"betake/tailnet/internal/shape"
)

const (
	pingBytes       = 32
	lossPings       = 1000
	lossSpacing     = 5 * time.Millisecond
	rttPings        = 60
	floodBytes      = 1200
	floodOffered    = 1.5
	floodWarmup     = 0.5
	floodTick       = time.Millisecond
	socketBuffer    = 8 << 20
	rateTolerance   = 0.10
	rttToleranceMS  = 3.0
	rttToleranceRel = 0.05
	queueSlackMS    = 20.0
)

type rttCheck struct {
	ExpectedMS float64 `json:"expected_ms"`
	MedianMS   float64 `json:"median_ms"`
	P95MS      float64 `json:"p95_ms"`
	Samples    int     `json:"samples"`
	Pass       bool    `json:"pass"`
}

type lossCheck struct {
	Expected float64 `json:"expected"`
	Measured float64 `json:"measured"`
	Sent     int     `json:"sent"`
	Pass     bool    `json:"pass"`
}

type rateCheck struct {
	Direction       string  `json:"direction"`
	RateKbps        float64 `json:"rate_kbps"`
	OfferedKbps     float64 `json:"offered_kbps"`
	ExpectedKbps    float64 `json:"expected_kbps"`
	MeasuredKbps    float64 `json:"measured_kbps"`
	MaxOneWayMS     float64 `json:"max_one_way_ms"`
	OneWayBoundMS   float64 `json:"one_way_bound_ms"`
	MedianOneWayMS  float64 `json:"median_one_way_ms"`
	DroppedAtQueue  uint64  `json:"dropped_at_queue"`
	RateWithinBound bool    `json:"rate_pass"`
	QueueWithin     bool    `json:"queue_pass"`
}

type profileCheck struct {
	Profile shape.Profile `json:"profile"`
	RTT     rttCheck      `json:"rtt"`
	Loss    lossCheck     `json:"loss"`
	Rates   []rateCheck   `json:"rates"`
	Pass    bool          `json:"pass"`
}

func runSelfCheck(path string, seconds float64) error {
	data, err := os.ReadFile(path)
	if err != nil {
		return err
	}
	var profiles []shape.Profile
	if err := json.Unmarshal(data, &profiles); err != nil {
		return err
	}
	var checks []profileCheck
	for _, profile := range profiles {
		check, err := checkProfile(profile, seconds)
		if err != nil {
			return err
		}
		checks = append(checks, check)
	}
	encoder := json.NewEncoder(os.Stdout)
	encoder.SetIndent("", " ")
	return encoder.Encode(checks)
}

type pair struct {
	shaped *shape.Conn
	viewer *net.UDPConn
}

func newPair(profile shape.Profile) (*pair, error) {
	raw, err := net.ListenUDP("udp4", &net.UDPAddr{IP: net.IPv4(127, 0, 0, 1)})
	if err != nil {
		return nil, err
	}
	raw.SetReadBuffer(socketBuffer)
	raw.SetWriteBuffer(socketBuffer)
	shaped, err := shape.Wrap(raw, profile)
	if err != nil {
		raw.Close()
		return nil, err
	}
	viewer, err := net.ListenUDP("udp4", &net.UDPAddr{IP: net.IPv4(127, 0, 0, 1)})
	if err != nil {
		shaped.Close()
		return nil, err
	}
	viewer.SetReadBuffer(socketBuffer)
	viewer.SetWriteBuffer(socketBuffer)
	return &pair{shaped, viewer}, nil
}

func (p *pair) close() {
	p.shaped.Close()
	p.viewer.Close()
}

func stamp(buffer []byte, sequence uint64) {
	binary.BigEndian.PutUint64(buffer[0:8], sequence)
	binary.BigEndian.PutUint64(buffer[8:16], uint64(time.Now().UnixNano()))
}

func unstamp(buffer []byte) (uint64, time.Duration) {
	sent := int64(binary.BigEndian.Uint64(buffer[8:16]))
	return binary.BigEndian.Uint64(buffer[0:8]), time.Duration(time.Now().UnixNano() - sent)
}

func echo(p *pair) {
	buffer := make([]byte, 64<<10)
	for {
		n, addr, err := p.shaped.ReadFrom(buffer)
		if err != nil {
			return
		}
		p.shaped.WriteTo(buffer[:n], addr)
	}
}

func worstOneWayMS(link shape.Link) float64 {
	return link.DelayMS + link.JitterMS + link.QueueMS + float64(floodBytes*8)/link.RateKbps + queueSlackMS
}

func pings(profile shape.Profile, count int, spacing time.Duration) (map[uint64]time.Duration, error) {
	p, err := newPair(profile)
	if err != nil {
		return nil, err
	}
	defer p.close()
	go echo(p)
	var mu sync.Mutex
	rtts := map[uint64]time.Duration{}
	go func() {
		buffer := make([]byte, 64<<10)
		for {
			n, _, err := p.viewer.ReadFrom(buffer)
			if err != nil {
				return
			}
			if n >= 16 {
				sequence, rtt := unstamp(buffer)
				mu.Lock()
				rtts[sequence] = rtt
				mu.Unlock()
			}
		}
	}()
	payload := make([]byte, pingBytes)
	for i := range count {
		stamp(payload, uint64(i))
		p.viewer.WriteTo(payload, p.shaped.LocalAddr())
		time.Sleep(spacing)
	}
	time.Sleep(time.Duration((worstOneWayMS(profile.Down) + worstOneWayMS(profile.Up)) * float64(time.Millisecond)))
	mu.Lock()
	defer mu.Unlock()
	return maps.Clone(rtts), nil
}

func quantile(values []float64, q float64) float64 {
	if len(values) == 0 {
		return math.NaN()
	}
	sorted := slices.Clone(values)
	slices.Sort(sorted)
	return sorted[min(len(sorted)-1, int(math.Floor(q*float64(len(sorted)-1)+0.5)))]
}

func checkRTT(profile shape.Profile) (rttCheck, error) {
	spacing := time.Duration(max(50, 2.5*max(profile.Down.JitterMS, profile.Up.JitterMS)) * float64(time.Millisecond))
	rtts, err := pings(profile, rttPings, spacing)
	if err != nil {
		return rttCheck{}, err
	}
	var values []float64
	for _, rtt := range rtts {
		values = append(values, float64(rtt)/float64(time.Millisecond))
	}
	expected := profile.Down.DelayMS + profile.Up.DelayMS
	median := quantile(values, 0.5)
	return rttCheck{
		ExpectedMS: expected, MedianMS: median, P95MS: quantile(values, 0.95), Samples: len(values),
		Pass: math.Abs(median-expected) <= max(rttToleranceMS, rttToleranceRel*expected),
	}, nil
}

func checkLoss(profile shape.Profile) (lossCheck, error) {
	rtts, err := pings(profile, lossPings, lossSpacing)
	if err != nil {
		return lossCheck{}, err
	}
	expected := 1 - (1-profile.Down.Loss)*(1-profile.Up.Loss)
	measured := 1 - float64(len(rtts))/lossPings
	tolerance := 3*math.Sqrt(max(expected*(1-expected), 1e-6)/lossPings) + 0.002
	return lossCheck{Expected: expected, Measured: measured, Sent: lossPings, Pass: math.Abs(measured-expected) <= tolerance}, nil
}

type floodSender func(payload []byte) error

func flood(send floodSender, rateKbps float64, duration time.Duration) {
	offeredBytesPerSecond := rateKbps * floodOffered * 1000 / 8
	payload := make([]byte, floodBytes)
	var sequence uint64
	ticker := time.NewTicker(floodTick)
	defer ticker.Stop()
	started := time.Now()
	for elapsed := time.Duration(0); elapsed < duration; elapsed = time.Since(started) {
		<-ticker.C
		for due := uint64(elapsed.Seconds() * offeredBytesPerSecond / floodBytes); sequence < due; sequence++ {
			stamp(payload, sequence)
			send(payload)
		}
	}
}

type arrival struct {
	at     time.Time
	oneWay time.Duration
	bytes  int
}

func collect(read func([]byte) (int, error), into *[]arrival, mu *sync.Mutex) {
	buffer := make([]byte, 64<<10)
	for {
		n, err := read(buffer)
		if err != nil {
			return
		}
		if n >= 16 {
			_, oneWay := unstamp(buffer)
			mu.Lock()
			*into = append(*into, arrival{time.Now(), oneWay, n})
			mu.Unlock()
		}
	}
}

func checkRate(profile shape.Profile, direction string, seconds float64) (rateCheck, error) {
	p, err := newPair(profile)
	if err != nil {
		return rateCheck{}, err
	}
	defer p.close()
	link := profile.Down
	if direction == "up" {
		link = profile.Up
	}
	var mu sync.Mutex
	var arrivals []arrival
	duration := time.Duration(seconds * float64(time.Second))
	started := time.Now()
	if direction == "down" {
		go collect(func(b []byte) (int, error) { n, _, err := p.viewer.ReadFrom(b); return n, err }, &arrivals, &mu)
		flood(func(b []byte) error { _, err := p.shaped.WriteTo(b, p.viewer.LocalAddr()); return err }, link.RateKbps, duration)
	} else {
		go collect(func(b []byte) (int, error) { n, _, err := p.shaped.ReadFrom(b); return n, err }, &arrivals, &mu)
		flood(func(b []byte) error { _, err := p.viewer.WriteTo(b, p.shaped.LocalAddr()); return err }, link.RateKbps, duration)
	}
	time.Sleep(time.Duration(worstOneWayMS(link) * float64(time.Millisecond)))
	mu.Lock()
	defer mu.Unlock()
	windowStart := started.Add(time.Duration(floodWarmup * float64(time.Second)))
	windowEnd := started.Add(duration)
	var bytes int
	var oneWays []float64
	worst := 0.0
	for _, a := range arrivals {
		ms := float64(a.oneWay) / float64(time.Millisecond)
		oneWays = append(oneWays, ms)
		worst = max(worst, ms)
		if !a.at.Before(windowStart) && a.at.Before(windowEnd) {
			bytes += a.bytes
		}
	}
	measured := float64(bytes*8) / windowEnd.Sub(windowStart).Seconds() / 1000
	expected := min(link.RateKbps, link.RateKbps*floodOffered*(1-link.Loss))
	down, up := p.shaped.Counts()
	counts := down
	if direction == "up" {
		counts = up
	}
	bound := worstOneWayMS(link)
	return rateCheck{
		Direction: direction, RateKbps: link.RateKbps, OfferedKbps: link.RateKbps * floodOffered,
		ExpectedKbps: expected, MeasuredKbps: measured,
		MaxOneWayMS: worst, OneWayBoundMS: bound, MedianOneWayMS: quantile(oneWays, 0.5),
		DroppedAtQueue:  counts.DroppedAtQueue,
		RateWithinBound: math.Abs(measured-expected) <= rateTolerance*expected,
		QueueWithin:     worst <= bound && counts.DroppedAtQueue > 0,
	}, nil
}

func checkProfile(profile shape.Profile, seconds float64) (profileCheck, error) {
	check := profileCheck{Profile: profile, Pass: true}
	var err error
	if check.RTT, err = checkRTT(profile); err != nil {
		return check, err
	}
	if check.Loss, err = checkLoss(profile); err != nil {
		return check, err
	}
	check.Pass = check.RTT.Pass && check.Loss.Pass
	for _, direction := range []string{"down", "up"} {
		rate, err := checkRate(profile, direction, seconds)
		if err != nil {
			return check, err
		}
		check.Rates = append(check.Rates, rate)
		check.Pass = check.Pass && rate.RateWithinBound && rate.QueueWithin
	}
	return check, nil
}
