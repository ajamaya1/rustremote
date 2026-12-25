// Package standin is a made-up Tailscale for tests: its own control server,
// relay and computers, all on this Mac. Nothing reaches the real one.
package standin

import (
	"context"
	"crypto/tls"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"net/netip"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"tailscale.com/derp/derpserver"
	"tailscale.com/net/netns"
	"tailscale.com/net/stun/stuntest"
	"tailscale.com/tailcfg"
	"tailscale.com/tsnet"
	"tailscale.com/tstest/integration/testcontrol"
	"tailscale.com/types/key"
	"tailscale.com/types/logger"
	"tailscale.com/types/nettype"
)

const Domain = "tail1.ts.net"

type Net struct {
	Control *testcontrol.Server
	URL     string

	mu      sync.Mutex
	folder  string
	next    int
	cleanup []func()
}

// relay starts one, for computers that can't reach each other directly.
func (n *Net) relay() *tailcfg.DERPMap {
	d := derpserver.New(key.NewNode(), logger.Discard)
	web := httptest.NewUnstartedServer(derpserver.Handler(d))
	web.Config.ErrorLog = logger.StdLogger(logger.Discard)
	web.Config.TLSNextProto = map[string]func(*http.Server, *tls.Conn, http.Handler){}
	web.StartTLS()
	stun, stop := stuntest.ServeWithPacketListener(tb{n: n}, nettype.Std{})
	n.cleanup = append(n.cleanup, func() { web.CloseClientConnections(); web.Close(); d.Close(); stop() })
	return &tailcfg.DERPMap{Regions: map[tailcfg.DERPRegionID]*tailcfg.DERPRegion{1: {
		RegionID: 1, RegionCode: "test", Nodes: []*tailcfg.DERPNode{{
			Name: "t1", RegionID: 1, HostName: "127.0.0.1", IPv4: "127.0.0.1", IPv6: "none",
			STUNPort: stun.Port, DERPPort: web.Listener.Addr().(*net.TCPAddr).Port,
			InsecureForTests: true, STUNTestIP: "127.0.0.1",
		}},
	}}}
}

// tb stands in for a test, which the helper for that wants.
type tb struct {
	testing.TB
	n *Net
}

func (t tb) Helper()                   {}
func (t tb) Logf(string, ...any)       {}
func (t tb) Log(...any)                {}
func (t tb) Cleanup(f func())          { t.n.cleanup = append(t.n.cleanup, f) }
func (t tb) Fatal(args ...any)         { panic(fmt.Sprint(args...)) }
func (t tb) Fatalf(f string, a ...any) { panic(fmt.Sprintf(f, a...)) }
func (t tb) Errorf(f string, a ...any) { panic(fmt.Sprintf(f, a...)) }

func New() (*Net, error) {
	netns.SetEnabled(false)
	folder, err := os.MkdirTemp("", "standin")
	if err != nil {
		return nil, err
	}
	n := &Net{folder: folder, next: 200}
	n.Control = &testcontrol.Server{
		Logf:             logger.Discard,
		DERPMap:          n.relay(),
		MagicDNSDomain:   Domain,
		AllNodesSameUser: true,
	}
	n.Control.HTTPTestServer = httptest.NewServer(n.Control)
	n.URL = n.Control.HTTPTestServer.URL
	n.Control.AddFakeNode() // one without a system or a name; also makes the server's list
	return n, nil
}

func (n *Net) Close() {
	n.Control.HTTPTestServer.CloseClientConnections()
	for i := len(n.cleanup) - 1; i >= 0; i-- {
		n.cleanup[i]()
	}
	os.RemoveAll(n.folder)
}

// Computer adds one that is only a name in the list. host is what it calls
// itself, dns what Tailscale calls it.
func (n *Net) Computer(host, dns, system string, online, mine bool) netip.Addr {
	n.mu.Lock()
	n.next++
	id := n.next
	n.mu.Unlock()
	ip := netip.AddrFrom4([4]byte{100, 64, 9, byte(id)})
	user := tailcfg.UserID(123)
	if !mine {
		user = 999
	}
	n.Control.UpdateNode(&tailcfg.Node{
		ID: tailcfg.NodeID(id), StableID: tailcfg.StableNodeID(fmt.Sprint("n", id)), User: user,
		Name: dns + ".", Machine: key.NewMachine().Public(), Key: key.NewNode().Public(), DiscoKey: key.NewDisco().Public(),
		MachineAuthorized: true, Online: &online,
		Addresses: []netip.Prefix{netip.PrefixFrom(ip, 32)}, AllowedIPs: []netip.Prefix{netip.PrefixFrom(ip, 32)},
		Hostinfo: (&tailcfg.Hostinfo{OS: system, Hostname: host}).View(),
	})
	return ip
}

// Change finds computers by the start of their name in the network.
func (n *Net) Change(dns string, f func(*tailcfg.Node)) int {
	found := 0
	for _, c := range n.Control.AllNodes() {
		if strings.HasPrefix(c.Name, dns) {
			f(c)
			n.Control.UpdateNode(c)
			found++
		}
	}
	return found
}

// Renew is what the real Tailscale does when somebody signs in again: the
// device gets more time.
func (n *Net) Renew(dns string) int {
	return n.Change(dns, func(c *tailcfg.Node) {
		if !c.KeyExpiry.IsZero() {
			c.KeyExpiry = time.Now().Add(24 * time.Hour)
		}
	})
}

func (n *Net) Online(dns string, online bool) int {
	return n.Change(dns, func(c *tailcfg.Node) { c.Online = &online })
}

// Real adds a computer that can be connected to. Call it before
// Control.RequireAuth is set.
func (n *Net) Real(name string) (*tsnet.Server, netip.Addr, error) {
	s := &tsnet.Server{Dir: filepath.Join(n.folder, name), Hostname: name, ControlURL: n.URL, UserLogf: logger.Discard}
	ctx, cancel := context.WithTimeout(context.Background(), time.Minute)
	defer cancel()
	st, err := s.Up(ctx)
	if err != nil {
		s.Close()
		return nil, netip.Addr{}, err
	}
	n.cleanup = append(n.cleanup, func() { s.Close() })
	n.Online(name+".", true)
	return s, st.TailscaleIPs[0], nil
}

// Forward passes a port of a real computer on to an address on this Mac.
func Forward(s *tsnet.Server, port int, to string) error {
	l, err := s.Listen("tcp", fmt.Sprint(":", port))
	if err != nil {
		return err
	}
	go func() {
		for {
			c, err := l.Accept()
			if err != nil {
				return
			}
			go func() {
				defer c.Close()
				d, err := net.Dial("tcp", to)
				if err != nil {
					return
				}
				defer d.Close()
				go func() { io.Copy(d, c); d.(*net.TCPConn).CloseWrite() }()
				io.Copy(c, d)
			}()
		}
	}()
	return nil
}
