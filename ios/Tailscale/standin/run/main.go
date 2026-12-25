// A made-up Tailscale for the app in the simulator (see ../../../Walkthrough).
//
//	run <address to listen on> [address of a made-up Mac, for a computer "studio"]
//
// The app gets http://<address>/ as its Tailscale. Under /test/ are the things
// that people do in the real one:
//
//	/test/sign-in?page=...   signs in on that page
//	/test/approve            lets the iPad in (with /test/ask-approval before)
//	/test/online?name=x      and /test/offline
//	/test/add?name=x         a new computer
//	/test/expire             the iPad has to sign in again
package main

import (
	"fmt"
	"log"
	"net/http"
	"net/http/httputil"
	"net/url"
	"os"
	"strings"
	"time"

	"github.com/tailscale/libtailscale/labcommander/standin"
	"tailscale.com/tailcfg"
)

const ipad = "labcommander-ipad"

func main() {
	log.SetFlags(0)
	n, err := standin.New()
	if err != nil {
		log.Fatal(err)
	}
	if len(os.Args) > 2 {
		s, _, err := n.Real("studio")
		if err != nil {
			log.Fatal(err)
		}
		if err := standin.Forward(s, 5900, os.Args[2]); err != nil {
			log.Fatal(err)
		}
		// It announces no system by itself that has a screen to show.
		n.Change("studio.", func(c *tailcfg.Node) {
			h := c.Hostinfo.AsStruct()
			h.OS, h.Hostname = "macOS", "Studio"
			c.Hostinfo = h.View()
		})
	}
	for _, c := range []struct {
		host, dns, system string
		online, mine      bool
	}{
		{"Reception", "reception", "windows", true, true},
		{"build-server", "build-server", "linux", true, true},
		{"Old-Laptop", "old-laptop", "windows", false, true},
		{"phone", "phone", "iOS", true, true},
		{"Tap\r\nme \u202eknab ruoy", "hostile", "macOS", true, false},
		{strings.Repeat("very-long-", 30), "long", "linux", true, false},
	} {
		n.Computer(c.host, c.dns+"."+standin.Domain, c.system, c.online, c.mine)
	}
	n.Control.RequireAuth = true

	at, _ := url.Parse(n.URL)
	// The relay of requests must also pass on Tailscale's own protocol, which
	// takes a connection over; ReverseProxy does that for "Upgrade".
	pass := httputil.NewSingleHostReverseProxy(at)
	pass.FlushInterval = -1
	did := func(ok bool, w http.ResponseWriter) {
		if !ok {
			w.WriteHeader(http.StatusNotFound)
		}
		fmt.Fprintln(w, ok)
	}
	http.Handle("/", pass)
	http.HandleFunc("/test/", func(w http.ResponseWriter, r *http.Request) {
		name := r.URL.Query().Get("name")
		log.Print(r.URL.Path, " ", name)
		switch strings.TrimPrefix(r.URL.Path, "/test/") {
		case "sign-in":
			ok := n.Control.CompleteAuth(r.URL.Query().Get("page"))
			n.Renew(ipad)
			did(ok, w)
		case "ask-approval":
			n.Control.RequireMachineAuth = true
			did(true, w)
		case "approve":
			n.Control.RequireMachineAuth = false
			did(n.Change(ipad, func(c *tailcfg.Node) { c.MachineAuthorized = true }) > 0, w)
		case "online", "offline":
			did(n.Online(name, strings.HasSuffix(r.URL.Path, "/online")) > 0, w)
		case "add":
			n.Computer(name, strings.ToLower(name)+"."+standin.Domain, "macOS", true, true)
			did(true, w)
		case "expire":
			did(n.Change(ipad, func(c *tailcfg.Node) { c.KeyExpiry = time.Now().Add(-time.Minute) }) > 0, w)
		default:
			did(false, w)
		}
	})
	log.Print("ready")
	log.Fatal(http.ListenAndServe(os.Args[1], nil))
}
