// A small Tailscale device inside the app, made with Tailscale's own library
// (tsnet). It only does what the app needs: sign in, say which computers there
// are, and connect to them.
//
// It takes no connections from anyone. Apart from the UDP port that Tailscale's
// encrypted traffic goes through, nothing here listens, not even on this device
// alone, and "shields up" refuses what other computers of the network send
// unasked. See docs/BUILDING-TAILSCALE.md.
package main

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"log"
	"net"
	"net/netip"
	"os"
	"strings"
	"sync"
	"sync/atomic"
	"syscall"
	"time"

	"gvisor.dev/gvisor/pkg/tcpip/adapters/gonet"
	"tailscale.com/client/local"
	"tailscale.com/envknob"
	"tailscale.com/ipn"
	"tailscale.com/ipn/ipnstate"
	"tailscale.com/net/netmon"
	"tailscale.com/net/tsaddr"
	"tailscale.com/tailcfg"
	"tailscale.com/tsnet"
	"tailscale.com/types/logger"
)

// View is what the app is told.
type View struct {
	// Seq goes up with every change.
	Seq uint64 `json:"seq"`
	// State is Tailscale's own word for it: "NoState" (it doesn't know yet),
	// "NeedsLogin", "NeedsMachineAuth", "Starting", "Running" or "Stopped"; and
	// "Off" when there is no device.
	State string `json:"state"`
	// URL is the page to sign in on, while one is waiting.
	URL string `json:"url"`
	// Problem is "", "offline", "expired", "locked" (the network's lock), "logs"
	// (the network insists on activity logs) or "failed".
	Problem string `json:"problem"`
	// Name is this device's name in the network, once it has one.
	Name string `json:"name"`
	// Status is the part of "tailscale status --json" that the app reads.
	Status *Status `json:"status,omitempty"`
}

type Status struct {
	BackendState string
	Self         Peer
	Peer         map[string]Peer
}

type Peer struct {
	HostName     string
	DNSName      string
	OS           string
	TailscaleIPs []netip.Addr
	Online       bool
	UserID       tailcfg.UserID
}

var (
	errOff      = errors.New("the device isn't signed in")
	errStranger = errors.New("no such computer in the network")
)

// How long without any answer before it counts as offline.
const offlineAfter = 15 * time.Second

type Node struct {
	s      *tsnet.Server
	lc     *local.Client
	ctx    context.Context
	cancel context.CancelFunc
	began  time.Time

	mu      sync.Mutex
	view    View
	changed chan struct{} // closed and replaced with every change
	state   ipn.State
	url     string
	logs    bool // the network insists on activity logs
	peers   map[string]netip.Addr
	paths   map[netip.Addr]*path
	udp     map[int32]func()
	nextUDP int32
}

// Start makes the device, or brings back the one kept in folder. It returns at
// once; Wait tells how it goes. control is empty for the real Tailscale.
func Start(folder, name, control string, logf logger.Logf) (*Node, error) {
	// Tailscale's log upload isn't even compiled in (see build.sh). This also
	// says so to the network, which may insist on it and then refuses.
	envknob.SetNoLogsNoSupport()
	if logf == nil {
		log.SetOutput(io.Discard) // would name computers and the sign-in page
		logf = logger.Discard
	}
	n := &Node{
		s:       &tsnet.Server{Dir: folder, Hostname: name, ControlURL: control, Logf: logf, UserLogf: logf},
		began:   time.Now(),
		changed: make(chan struct{}),
		peers:   map[string]netip.Addr{},
		paths:   map[netip.Addr]*path{},
		udp:     map[int32]func(){},
	}
	n.view = View{Seq: 1, State: ipn.NoState.String()}
	n.ctx, n.cancel = context.WithCancel(context.Background())
	lc, err := n.s.LocalClient() // also starts it
	if err != nil {
		n.Close()
		return nil, err
	}
	n.lc = lc
	// Nobody connects to this device, it only connects to others. (There is
	// nothing to connect to either way.) No routes to other networks.
	_, err = lc.EditPrefs(n.ctx, &ipn.MaskedPrefs{
		Prefs:        ipn.Prefs{ShieldsUp: true},
		ShieldsUpSet: true,
		RouteAllSet:  true,
	})
	if err != nil {
		n.Close()
		return nil, err
	}
	go n.watch()
	return n, nil
}

func (n *Node) Close() {
	n.cancel()
	n.mu.Lock()
	udp := n.udp
	n.udp = map[int32]func(){}
	n.mu.Unlock()
	for _, end := range udp {
		end()
	}
	n.s.Close()
	n.mu.Lock()
	defer n.mu.Unlock()
	n.view = View{Seq: n.view.Seq + 1, State: "Off"}
	n.wakeLocked()
}

func (n *Node) wakeLocked() {
	close(n.changed)
	n.changed = make(chan struct{})
}

// Wait returns what there is once it is newer than seen, or after at most d.
func (n *Node) Wait(seen uint64, d time.Duration) View {
	late := time.After(d)
	for {
		n.mu.Lock()
		v, changed := n.view, n.changed
		n.mu.Unlock()
		if v.Seq > seen {
			return v
		}
		select {
		case <-changed:
		case <-late:
			return v
		}
	}
}

// watch follows Tailscale's own notifications. Only the wait for a first answer
// and the check for "offline" go by the clock.
func (n *Node) watch() {
	dirty := make(chan struct{}, 1)
	mark := func() {
		select {
		case dirty <- struct{}{}:
		default:
		}
	}
	go n.listen(mark)
	clock := time.NewTicker(5 * time.Second)
	defer clock.Stop()
	for {
		select {
		case <-n.ctx.Done():
			return
		case <-dirty:
			// Changes come in bursts.
			time.Sleep(100 * time.Millisecond)
			select {
			case <-dirty:
			default:
			}
			n.look()
		case <-clock.C:
			n.look()
		}
	}
}

func (n *Node) listen(mark func()) {
	for n.ctx.Err() == nil {
		w, err := n.lc.WatchIPNBus(n.ctx, ipn.NotifyInitialState|ipn.NotifyPeerPatches|ipn.NotifyInitialHealthState)
		for err == nil {
			var m ipn.Notify
			if m, err = w.Next(); err == nil && n.heard(&m) {
				mark()
			}
		}
		if w != nil {
			w.Close()
		}
		select {
		case <-n.ctx.Done():
		case <-time.After(time.Second):
		}
	}
}

// heard says whether anything changed that the app shows.
func (n *Node) heard(m *ipn.Notify) bool {
	n.mu.Lock()
	defer n.mu.Unlock()
	news := m.SelfChange != nil || m.PeersChanged != nil || m.PeersRemoved != nil || m.Health != nil || m.LoginFinished != nil
	if m.State != nil {
		n.state, news = *m.State, true
		if n.state != ipn.NeedsLogin {
			n.url = ""
		}
	}
	if m.BrowseToURL != nil {
		n.url, news = *m.BrowseToURL, true
	}
	if m.ErrMessage != nil {
		news = true
		n.logs = n.logs || strings.Contains(*m.ErrMessage, "requires logging")
	}
	for _, p := range m.PeerChangedPatch {
		news = news || p.Online != nil || p.KeyExpiry != nil
	}
	return news
}

// look asks for the present state and publishes it if it differs.
func (n *Node) look() {
	ctx, cancel := context.WithTimeout(n.ctx, 10*time.Second)
	defer cancel()
	st, err := n.lc.Status(ctx)
	if err != nil {
		return
	}
	v := View{State: st.BackendState}
	peers := map[string]netip.Addr{}
	if st.Self != nil {
		v.Name = strings.SplitN(st.Self.DNSName, ".", 2)[0]
	}
	if st.BackendState == ipn.Running.String() {
		v.Status = &Status{BackendState: st.BackendState, Peer: map[string]Peer{}}
		if st.Self != nil {
			v.Status.Self = brief(st.Self)
		}
		own := ""
		if st.CurrentTailnet != nil {
			own = "." + strings.ToLower(strings.Trim(st.CurrentTailnet.MagicDNSSuffix, "."))
		}
		for k, p := range st.Peer {
			if p == nil {
				continue
			}
			b := brief(p)
			v.Status.Peer[k.String()] = b
			learn(peers, b, own)
		}
	}
	n.mu.Lock()
	defer n.mu.Unlock()
	if v.State == ipn.NeedsLogin.String() {
		v.URL = n.url
		if v.URL == "" {
			v.URL = st.AuthURL
		}
	}
	v.Problem = problem(st, v.URL, time.Since(n.began), n.logs)
	n.peers = peers
	n.publishLocked(v)
}

func (n *Node) publishLocked(v View) {
	v.Seq = n.view.Seq
	was, _ := json.Marshal(n.view)
	is, _ := json.Marshal(v)
	if string(was) != string(is) {
		v.Seq++
		n.view = v
		n.wakeLocked()
	}
}

func brief(p *ipnstate.PeerStatus) Peer {
	return Peer{HostName: p.HostName, DNSName: p.DNSName, OS: p.OS, TailscaleIPs: p.TailscaleIPs, Online: p.Online, UserID: p.UserID}
}

// learn notes what a computer can be called when connecting: its addresses and
// the name Tailscale gave it. Never the name it gives itself.
func learn(peers map[string]netip.Addr, p Peer, own string) {
	if len(p.TailscaleIPs) == 0 {
		return
	}
	to := p.TailscaleIPs[0]
	for _, ip := range p.TailscaleIPs {
		if ip.Is4() {
			to = ip
			break
		}
	}
	for _, ip := range p.TailscaleIPs {
		peers[ip.String()] = ip
	}
	if name := strings.ToLower(strings.Trim(p.DNSName, ".")); name != "" {
		peers[name] = to
		// The short name only for this network's own computers: one that is
		// shared from elsewhere could be called the same.
		if short, ok := strings.CutSuffix(name, own); ok && own != "." && own != "" {
			peers[short] = to
		}
	}
}

func problem(st *ipnstate.Status, url string, since time.Duration, logs bool) string {
	if logs {
		return "logs"
	}
	health := strings.Join(st.Health, "\n")
	if strings.Contains(health, "locked out") {
		return "locked"
	}
	switch st.BackendState {
	case ipn.NeedsLogin.String():
		if st.Self != nil && st.Self.KeyExpiry != nil && !st.Self.KeyExpiry.IsZero() && st.Self.KeyExpiry.Before(time.Now()) {
			return "expired"
		}
		if url == "" && since > offlineAfter {
			return "offline"
		}
	case ipn.NoState.String(), ipn.Starting.String():
		if since > offlineAfter {
			return "offline"
		}
	case ipn.Running.String():
		for _, s := range []string{"the network is down", "could not connect to any relay", "Unable to connect to the Tailscale coordination"} {
			if strings.Contains(health, s) {
				return "offline"
			}
		}
	}
	return ""
}

// SignIn asks for a new page to sign in on. Starting does so by itself when
// nobody is signed in.
func (n *Node) SignIn() error {
	n.mu.Lock()
	n.url, n.began = "", time.Now()
	n.mu.Unlock()
	return n.lc.StartLoginInteractive(n.ctx)
}

// SignOut tells Tailscale to forget this device. The caller closes the node and
// deletes the folder, also when this fails.
func (n *Node) SignOut(d time.Duration) error {
	ctx, cancel := context.WithTimeout(n.ctx, d)
	defer cancel()
	return n.lc.Logout(ctx)
}

// Wake is for after a sleep and for a change of network: iPadOS may have taken
// the sockets away meanwhile. way is the network interface that is used now, or
// "" if not known; iPadOS tells the app more reliably than Tailscale finds out.
func (n *Node) Wake(way string) {
	netmon.UpdateLastKnownDefaultRouteInterface(way)
	if m, ok := n.s.Sys().NetMon.GetOK(); ok {
		m.InjectEvent()
	}
	n.mu.Lock()
	n.began = time.Now()
	n.mu.Unlock()
	ctx, cancel := context.WithTimeout(n.ctx, 5*time.Second)
	defer cancel()
	for _, do := range []string{"rebind", "restun"} {
		n.lc.DebugAction(ctx, do)
	}
}

// ---------------------------------------------------------- connections ---

// find waits until the device is connected, then looks the computer up.
func (n *Node) find(ctx context.Context, host string) (netip.Addr, error) {
	host = strings.ToLower(strings.Trim(host, ".[]"))
	if ip, err := netip.ParseAddr(host); err == nil {
		host = ip.Unmap().String()
	}
	for {
		n.mu.Lock()
		state, ip, changed := n.view.State, n.peers[host], n.changed
		n.mu.Unlock()
		if ip.IsValid() {
			return ip, nil
		}
		switch state {
		case ipn.Running.String():
			return ip, errStranger
		case ipn.NoState.String(), ipn.Starting.String():
		default:
			return ip, errOff
		}
		select {
		case <-changed:
		case <-ctx.Done():
			return ip, ctx.Err()
		}
	}
}

// Dial connects a computer's port to a socket of this device, and returns the
// computer's address. The socket is taken over in any case.
func (n *Node) Dial(host string, port uint16, d time.Duration, socket int) (netip.Addr, error) {
	ours, err := take(socket)
	if err != nil {
		return netip.Addr{}, err
	}
	ctx, cancel := context.WithTimeout(n.ctx, d)
	defer cancel()
	ip, err := n.find(ctx, host)
	if err != nil {
		ours.Close()
		return ip, err
	}
	theirs, err := n.s.Dial(ctx, "tcp", netip.AddrPortFrom(ip, port).String())
	if err == nil {
		// tsnet uses the ordinary network for addresses it doesn't know. The
		// computer was there a moment ago, but only this is proof.
		if _, inside := theirs.(*gonet.TCPConn); !inside {
			theirs.Close()
			err = errStranger
		}
	}
	if err != nil {
		ours.Close()
		return ip, err
	}
	go n.join(ip, ours, theirs)
	return ip, nil
}

func take(socket int) (net.Conn, error) {
	f := os.NewFile(uintptr(socket), "app")
	if f == nil {
		return nil, syscall.EBADF
	}
	defer f.Close() // FileConn has made its own copy
	return net.FileConn(f)
}

type halves interface {
	CloseWrite() error
}

func (n *Node) join(ip netip.Addr, ours, theirs net.Conn) {
	p := n.path(ip)
	defer n.leave(p)
	end := func() { ours.Close(); theirs.Close() }
	defer end()
	defer p.add(end)()
	copied := make(chan struct{}, 2)
	pass := func(to, from net.Conn, heard *atomic.Int64) {
		b := make([]byte, 128<<10)
		for {
			k, err := from.Read(b)
			if k > 0 {
				if heard != nil {
					heard.Add(1)
				}
				if _, e := to.Write(b[:k]); e != nil {
					// Nothing more can be delivered: let the other side know.
					end()
					break
				}
			}
			if err != nil {
				if h, ok := to.(halves); ok && err == io.EOF {
					h.CloseWrite()
				} else {
					end()
				}
				break
			}
		}
		copied <- struct{}{}
	}
	go pass(theirs, ours, nil)
	go pass(ours, theirs, &p.heard)
	<-copied
	<-copied
}

// UDP passes datagrams between own port of this device in the network and a
// port of one computer, to and from a connected socket. Returns a number for
// EndUDP. The socket is taken over in any case.
func (n *Node) UDP(host string, own, port uint16, socket int) (int32, error) {
	ours, err := take(socket)
	if err != nil {
		return 0, err
	}
	ctx, cancel := context.WithTimeout(n.ctx, 5*time.Second)
	defer cancel()
	ip, err := n.find(ctx, host)
	if err != nil {
		ours.Close()
		return 0, err
	}
	me, me6 := n.s.TailscaleIPs()
	if ip.Is6() {
		me = me6
	}
	if !me.IsValid() {
		ours.Close()
		return 0, errOff
	}
	theirs, err := n.s.ListenPacket("udp", netip.AddrPortFrom(me, own).String())
	if err != nil {
		ours.Close()
		return 0, err
	}
	to := net.UDPAddrFromAddrPort(netip.AddrPortFrom(ip, port))
	var once sync.Once
	end := func() { once.Do(func() { ours.Close(); theirs.Close() }) }
	var last atomic.Pointer[net.UDPAddr]
	last.Store(to)
	go func() {
		defer end()
		b := make([]byte, 64<<10)
		for {
			k, from, err := theirs.ReadFrom(b)
			if err != nil {
				return
			}
			// Only that computer.
			if a, ok := from.(*net.UDPAddr); ok && a.AddrPort().Addr().Unmap() == ip {
				if a.Port != last.Load().Port {
					last.Store(a)
				}
				if _, err := ours.Write(b[:k]); errors.Is(err, net.ErrClosed) {
					return
				}
			}
		}
	}()
	go func() {
		defer end()
		b := make([]byte, 64<<10)
		for {
			k, err := ours.Read(b)
			if errors.Is(err, syscall.ECONNREFUSED) {
				return // the app has closed its end
			}
			if err != nil {
				return
			}
			theirs.WriteTo(b[:k], last.Load())
		}
	}()
	n.mu.Lock()
	defer n.mu.Unlock()
	n.nextUDP++
	n.udp[n.nextUDP] = end
	return n.nextUDP, nil
}

func (n *Node) EndUDP(id int32) {
	n.mu.Lock()
	end := n.udp[id]
	delete(n.udp, id)
	n.mu.Unlock()
	if end != nil {
		end()
	}
}

// path is the way to one computer, measured while there are connections. The
// app only sees a socket on this device, so it can't measure or miss anything
// itself.
type path struct {
	ip    netip.Addr
	uses  int // guarded by Node.mu
	stop  context.CancelFunc
	rtt   atomic.Int64 // microseconds, 0 = not known
	heard atomic.Int64

	mu   sync.Mutex
	ends map[int]func()
	next int
}

const (
	pingEvery = 2 * time.Second
	// This many pings in a row without an answer, and nothing else either: the
	// connection is dead, after about 20 seconds as on the desktop. Counted, so
	// that a sleep of the iPad isn't silence.
	silent = 5
)

func (p *path) add(end func()) (remove func()) {
	p.mu.Lock()
	defer p.mu.Unlock()
	p.next++
	id := p.next
	p.ends[id] = end
	return func() {
		p.mu.Lock()
		defer p.mu.Unlock()
		delete(p.ends, id)
	}
}

func (n *Node) path(ip netip.Addr) *path {
	n.mu.Lock()
	defer n.mu.Unlock()
	p := n.paths[ip]
	if p == nil {
		ctx, stop := context.WithCancel(n.ctx)
		p = &path{ip: ip, stop: stop, ends: map[int]func(){}}
		n.paths[ip] = p
		go n.measure(ctx, p)
	}
	p.uses++
	return p
}

func (n *Node) leave(p *path) {
	n.mu.Lock()
	defer n.mu.Unlock()
	if p.uses--; p.uses == 0 {
		p.stop()
		delete(n.paths, p.ip)
	}
}

func (n *Node) measure(ctx context.Context, p *path) {
	missed, heard := 0, int64(0)
	for {
		one, cancel := context.WithTimeout(ctx, pingEvery)
		r, err := n.lc.Ping(one, p.ip, tailcfg.PingDisco)
		cancel()
		if h := p.heard.Load(); h != heard {
			missed, heard = 0, h
		} else {
			missed++
		}
		if err == nil && r.Err == "" && r.LatencySeconds > 0 {
			missed = 0
			p.rtt.Store(max(1, int64(r.LatencySeconds*1e6)))
		}
		if missed >= silent {
			missed = 0
			p.mu.Lock()
			for _, end := range p.ends {
				go end()
			}
			p.mu.Unlock()
		}
		select {
		case <-ctx.Done():
			return
		case <-time.After(pingEvery):
		}
	}
}

// RTT is the last measured round trip to a computer with a connection, in
// microseconds; 0 if not known.
func (n *Node) RTT(host string) int64 {
	ip, err := netip.ParseAddr(host)
	if err != nil || !tsaddr.IsTailscaleIP(ip) {
		return 0
	}
	n.mu.Lock()
	defer n.mu.Unlock()
	if p := n.paths[ip]; p != nil {
		return p.rtt.Load()
	}
	return 0
}
