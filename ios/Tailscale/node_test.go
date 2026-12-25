package main

import (
	"bytes"
	"crypto/rand"
	"errors"
	"io"
	"net"
	"net/netip"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/tailscale/libtailscale/labcommander/standin"
	"tailscale.com/tailcfg"
)

func network(t *testing.T) *standin.Net {
	t.Helper()
	n, err := standin.New()
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(n.Close)
	return n
}

func start(t *testing.T, folder string, n *standin.Net) *Node {
	t.Helper()
	d, err := Start(folder, "labcommander-ipad", n.URL, func(string, ...any) {})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(d.Close)
	return d
}

func until(t *testing.T, d *Node, what string, ok func(View) bool) View {
	t.Helper()
	var v View
	for end := time.Now().Add(40 * time.Second); time.Now().Before(end); {
		if v = d.Wait(v.Seq, time.Second); ok(v) {
			return v
		}
	}
	t.Fatalf("no %s; the last was %+v", what, v)
	return v
}

func running(v View) bool { return v.State == "Running" && v.Status != nil }

func (v View) named(dns string) *Peer {
	if v.Status != nil {
		for _, p := range v.Status.Peer {
			if strings.HasPrefix(p.DNSName, dns) {
				return &p
			}
		}
	}
	return nil
}

// A pair of sockets on this device, as the app makes them.
func pair(t *testing.T) (net.Conn, int) {
	t.Helper()
	l, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer l.Close()
	a, err := net.Dial("tcp", l.Addr().String())
	if err != nil {
		t.Fatal(err)
	}
	b, err := l.Accept()
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { a.Close() })
	return a, handOver(t, b.(*net.TCPConn))
}

func handOver(t *testing.T, c interface{ File() (*os.File, error) }) int {
	f, err := c.File()
	if err != nil {
		t.Fatal(err)
	}
	c.(io.Closer).Close()
	fd := int(f.Fd())
	t.Cleanup(func() { _ = f.Name() }) // not collected (and closed) before the end
	return dup(t, fd, f)
}

func TestSigningIn(t *testing.T) {
	n := network(t)
	n.Computer("Studio", "studio."+standin.Domain, "macOS", true, true)
	n.Computer("a\r\nb\u202ec", "odd."+standin.Domain, "linux", true, false)
	n.Control.RequireAuth = true
	folder := t.TempDir()
	d := start(t, folder, n)
	v := until(t, d, "page to sign in on", func(v View) bool { return v.URL != "" })
	if v.State != "NeedsLogin" || v.Problem != "" || !strings.HasPrefix(v.URL, n.URL+"/auth/") {
		t.Fatalf("%+v", v)
	}
	if !n.Control.CompleteAuth(v.URL) {
		t.Fatal("not the page the server meant")
	}
	v = until(t, d, "list", func(v View) bool { return running(v) && v.named("studio") != nil })
	if v.URL != "" || v.Name != "labcommander-ipad" {
		t.Errorf("%+v", v)
	}
	p := v.named("studio")
	if p.HostName != "Studio" || p.OS != "macOS" || !p.Online || p.UserID != v.Status.Self.UserID {
		t.Errorf("%+v", p)
	}
	// Names go to the app as they are; it cleans them (src/tailnet.rs).
	if odd := v.named("odd"); odd == nil || odd.UserID == v.Status.Self.UserID {
		t.Errorf("%+v", odd)
	}

	// Heard of by itself, well before anything is asked for by the clock.
	n.Online("studio", false)
	began := time.Now()
	until(t, d, "computer that went off", func(v View) bool { p := v.named("studio"); return p != nil && !p.Online })
	if time.Since(began) > 3*time.Second {
		t.Errorf("took %v", time.Since(began))
	}
	n.Computer("New", "new."+standin.Domain, "windows", true, true)
	until(t, d, "new computer", func(v View) bool { return v.named("new") != nil })

	// Brought back from its folder: no signing in again.
	d.Close()
	if v := d.Wait(0, 0); v.State != "Off" {
		t.Errorf("%+v", v)
	}
	d = start(t, folder, n)
	for v = d.Wait(0, 0); !running(v); v = d.Wait(v.Seq, 5*time.Second) {
		if v.State != "NoState" && v.State != "Starting" || v.Problem != "" {
			t.Fatalf("%+v", v)
		}
	}
	d.Close()

	// What it leaves behind: no logs, only for the owner of the files.
	filepath.Walk(folder, func(path string, i os.FileInfo, err error) error {
		t.Log(i.Mode(), i.Size(), strings.TrimPrefix(path, folder))
		if strings.Contains(path, ".log") {
			t.Error("a log")
		}
		if i.Mode().IsRegular() && i.Mode().Perm()&0o077 != 0 {
			t.Errorf("others may read %s", path)
		}
		return nil
	})
}

func TestApprovalByAnAdmin(t *testing.T) {
	n := network(t)
	n.Control.RequireMachineAuth = true
	d := start(t, t.TempDir(), n)
	until(t, d, "wait for approval", func(v View) bool { return v.State == "NeedsMachineAuth" })
	n.Change("labcommander-ipad", func(c *tailcfg.Node) { c.MachineAuthorized = true })
	until(t, d, "list", running)
}

func TestExpiredAndRemoved(t *testing.T) {
	n := network(t)
	n.Control.RequireAuth = true
	d := start(t, t.TempDir(), n)
	v := until(t, d, "page", func(v View) bool { return v.URL != "" })
	n.Control.CompleteAuth(v.URL)
	until(t, d, "list", running)
	past := time.Now().Add(-time.Minute)
	n.Change("labcommander-ipad", func(c *tailcfg.Node) { c.KeyExpiry = past })
	v = until(t, d, "expired key", func(v View) bool { return v.State == "NeedsLogin" })
	if v.Problem != "expired" {
		t.Errorf("%+v", v)
	}
	if _, err := d.Dial("100.64.9.9", 1, time.Second, func() int { _, s := pair(t); return s }()); !errors.Is(err, errOff) {
		t.Error(err)
	}
	// Signing in again brings a new page.
	if err := d.SignIn(); err != nil {
		t.Fatal(err)
	}
	v = until(t, d, "new page", func(v View) bool { return v.URL != "" })
	// And then it is as before.
	n.Computer("Studio", "studio."+standin.Domain, "macOS", true, true)
	if !n.Control.CompleteAuth(v.URL) {
		t.Fatal("not the page the server meant")
	}
	n.Renew("labcommander-ipad")
	until(t, d, "list after signing in again", func(v View) bool { return running(v) && v.Problem == "" && v.named("studio") != nil })
}

func TestSigningOut(t *testing.T) {
	n := network(t)
	d := start(t, t.TempDir(), n)
	until(t, d, "list", running)
	if err := d.SignOut(10 * time.Second); err != nil {
		t.Fatal(err)
	}
	until(t, d, "end", func(v View) bool { return v.State == "NeedsLogin" })
}

func TestNoInternet(t *testing.T) {
	if testing.Short() {
		t.Skip("takes 20 seconds")
	}
	l, _ := net.Listen("tcp", "127.0.0.1:0")
	url := "http://" + l.Addr().String()
	l.Close()
	d, err := Start(t.TempDir(), "x", url, func(string, ...any) {})
	if err != nil {
		t.Fatal(err)
	}
	defer d.Close()
	v := until(t, d, "word about it", func(v View) bool { return v.Problem != "" })
	if v.Problem != "offline" {
		t.Errorf("%+v", v)
	}
}

func TestConnections(t *testing.T) {
	n := network(t)
	s, ip, err := n.Real("den-mac")
	if err != nil {
		t.Fatal(err)
	}
	l, err := s.Listen("tcp", ":5900")
	if err != nil {
		t.Fatal(err)
	}
	const size = 256 << 20
	go func() {
		for {
			c, err := l.Accept()
			if err != nil {
				return
			}
			go func() {
				defer c.Close()
				kind := make([]byte, 1)
				if _, err := io.ReadFull(c, kind); err != nil {
					return
				}
				if kind[0] == 'e' {
					io.Copy(c, c)
					return
				}
				b := make([]byte, 1<<20)
				for sent := 0; sent < size; sent += len(b) {
					if _, err := c.Write(b); err != nil {
						return
					}
				}
			}()
		}
	}()
	d := start(t, t.TempDir(), n)
	// At once, as after opening the app: it waits for the network by itself.
	for _, host := range []string{ip.String(), "den-mac." + standin.Domain, "DEN-MAC", "den-mac." + standin.Domain + "."} {
		c, fd := pair(t)
		got, err := d.Dial(host, 5900, 30*time.Second, fd)
		if err != nil || got != ip {
			t.Fatalf("%s: %v %v", host, got, err)
		}
		msg := make([]byte, 300_000)
		rand.Read(msg)
		go func() { c.Write([]byte("e")); c.Write(msg); c.(*net.TCPConn).CloseWrite() }()
		back, err := io.ReadAll(c)
		if err != nil || !bytes.Equal(back, msg) {
			t.Fatalf("%s: %d bytes back, %v", host, len(back), err)
		}
	}

	c, fd := pair(t)
	if _, err := d.Dial(ip.String(), 5900, 5*time.Second, fd); err != nil {
		t.Fatal(err)
	}
	c.Write([]byte("f"))
	began := time.Now()
	k, err := io.Copy(io.Discard, c)
	took := time.Since(began)
	t.Logf("download: %d MB in %v, %.0f MB/s", k>>20, took, float64(k)/1e6/took.Seconds())
	if k != size || err != nil {
		t.Error(k, err)
	}

	// Not through the ordinary network, whatever the address.
	for _, host := range []string{"127.0.0.1", "100.64.77.7", "example.com", "", "192.168.1.1"} {
		c, fd := pair(t)
		if _, err := d.Dial(host, 5900, 5*time.Second, fd); !errors.Is(err, errStranger) {
			t.Errorf("%q: %v", host, err)
		}
		if _, err := c.Read(make([]byte, 1)); err == nil {
			t.Error("still open")
		}
	}
	_, fd = pair(t)
	if _, err := d.Dial(ip.String(), 81, 10*time.Second, fd); err == nil || code(err) != refused {
		t.Errorf("a closed port: %v", err)
	}

	c, fd = pair(t)
	if _, err := d.Dial(ip.String(), 5900, 5*time.Second, fd); err != nil {
		t.Fatal(err)
	}
	c.Write([]byte("e"))
	for end := time.Now().Add(15 * time.Second); d.RTT(ip.String()) == 0; time.Sleep(50 * time.Millisecond) {
		if time.Now().After(end) {
			t.Fatal("no round trip")
		}
	}
	t.Logf("round trip %d us", d.RTT(ip.String()))
	d.Wake("en0")
	c.Write([]byte("after"))
	b := make([]byte, 5)
	c.SetReadDeadline(time.Now().Add(20 * time.Second))
	if _, err := io.ReadFull(c, b); err != nil || string(b) != "after" {
		t.Errorf("after waking: %q %v", b, err)
	}

	// The other computer disappears without a word.
	if testing.Short() {
		return
	}
	c.SetReadDeadline(time.Now().Add(90 * time.Second))
	began = time.Now()
	s.Close()
	if _, err := io.ReadAll(c); errors.Is(err, os.ErrDeadlineExceeded) {
		t.Error("a dead connection was never ended")
	}
	t.Logf("noticed after %v", time.Since(began))
}

// Nobody can connect to this device, whatever is open in it.
func TestShieldsUp(t *testing.T) {
	n := network(t)
	s, _, err := n.Real("den-mac")
	if err != nil {
		t.Fatal(err)
	}
	d := start(t, t.TempDir(), n)
	v := until(t, d, "list", running)
	me := v.Status.Self.TailscaleIPs[0]
	l, err := d.s.Listen("tcp", ":7777")
	if err != nil {
		t.Fatal(err)
	}
	go func() {
		if c, err := l.Accept(); err == nil {
			t.Error("let someone in: ", c.RemoteAddr())
		}
	}()
	pc, err := d.s.ListenPacket("udp", netip.AddrPortFrom(me, 7778).String())
	if err != nil {
		t.Fatal(err)
	}
	go func() {
		if k, from, err := pc.ReadFrom(make([]byte, 100)); err == nil {
			t.Error("a datagram came in: ", k, from)
		}
	}()
	ctx, cancel := contextFor(8 * time.Second)
	defer cancel()
	if c, err := s.Dial(ctx, "tcp", netip.AddrPortFrom(me, 7777).String()); err == nil {
		c.Close()
		t.Error("connected")
	}
	if u, err := s.Dial(ctx, "udp", netip.AddrPortFrom(me, 7778).String()); err == nil {
		u.Write([]byte("hello"))
	}
	time.Sleep(2 * time.Second)
	pc.Close()
	l.Close()
}

func TestDatagrams(t *testing.T) {
	n := network(t)
	s, ip, err := n.Real("den-mac")
	if err != nil {
		t.Fatal(err)
	}
	other, _, err := n.Real("other")
	if err != nil {
		t.Fatal(err)
	}
	mac, err := s.ListenPacket("udp", netip.AddrPortFrom(ip, 5901).String())
	if err != nil {
		t.Fatal(err)
	}
	defer mac.Close()
	d := start(t, t.TempDir(), n)
	v := until(t, d, "list", running)
	me := v.Status.Self.TailscaleIPs[0]

	// Two connected sockets on this device, as the app makes them.
	a, err := net.ListenUDP("udp4", &net.UDPAddr{IP: net.IPv4(127, 0, 0, 1)})
	if err != nil {
		t.Fatal(err)
	}
	b, err := net.DialUDP("udp4", &net.UDPAddr{IP: net.IPv4(127, 0, 0, 1)}, a.LocalAddr().(*net.UDPAddr))
	if err != nil {
		t.Fatal(err)
	}
	defer a.Close()
	a.SetReadBuffer(4 << 20)
	to := b.LocalAddr()
	id, err := d.UDP(ip.String(), 5901, 5901, handOver(t, b))
	if err != nil || id == 0 {
		t.Fatal(id, err)
	}
	if _, err := d.UDP(ip.String(), 5901, 5901, func() int { _, s := pair(t); return s }()); err == nil {
		t.Error("the same port twice")
	}
	a.WriteTo([]byte("hello"), to)
	buf := make([]byte, 2000)
	mac.SetReadDeadline(time.Now().Add(20 * time.Second))
	k, from, err := mac.ReadFrom(buf)
	if err != nil || string(buf[:k]) != "hello" || from.String() != netip.AddrPortFrom(me, 5901).String() {
		t.Fatalf("%q from %v, %v", buf[:k], from, err)
	}

	// Like live video: pieces in bursts, 60 times a second.
	for _, rate := range []int{20, 50, 100, 200, 400} { // Mbit/s
		const piece, seconds = 1200, 3
		per := rate * 1_000_000 / 8 / 60 / piece
		got := make(chan int)
		go func() {
			all, b := 0, make([]byte, 2000)
			a.SetReadDeadline(time.Now().Add((seconds + 1) * time.Second))
			for {
				k, _, err := a.ReadFrom(b)
				if err != nil {
					break
				}
				if k == piece {
					all++
				}
			}
			got <- all
		}()
		p := make([]byte, piece)
		tick := time.NewTicker(time.Second / 60)
		for range 60 * seconds {
			<-tick.C
			for range per {
				mac.WriteTo(p, from)
			}
		}
		tick.Stop()
		sent, all := per*60*seconds, <-got
		t.Logf("%d Mbit/s: %d of %d pieces lost (%.2f%%)", rate, sent-all, sent, 100*float64(sent-all)/float64(sent))
		if rate <= 50 && sent-all > sent/50 {
			t.Error("too many")
		}
	}

	// Someone else in the network isn't heard.
	ctx, cancel := contextFor(5 * time.Second)
	defer cancel()
	u, err := other.Dial(ctx, "udp", netip.AddrPortFrom(me, 5901).String())
	if err == nil {
		u.Write([]byte("intruder"))
	}
	a.SetReadDeadline(time.Now().Add(2 * time.Second))
	if k, _, err := a.ReadFrom(buf); err == nil {
		t.Errorf("heard %q", buf[:k])
	}
	d.EndUDP(id)
	_, fd := pair(t)
	if id, err := d.UDP(ip.String(), 5901, 5901, fd); err != nil || id == 0 {
		t.Error("the port isn't free again: ", err)
	}
}
