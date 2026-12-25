package main

// The C interface. ios/Core/tailnode.h describes it.

// #include <stdint.h>
// #include <stdlib.h>
import "C"

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"strings"
	"sync"
	"syscall"
	"time"
	"unsafe"
)

func main() {}

// There is one device at most.
var (
	mu   sync.Mutex
	node *Node
	// Numbers go on when the device is started again.
	base uint64
)

func current() (*Node, uint64) {
	mu.Lock()
	defer mu.Unlock()
	return node, base
}

const (
	done        = 0
	notRunning  = 1
	stranger    = 2
	refused     = 3
	timedOut    = 4
	unreachable = 5
)

func code(err error) C.int {
	switch {
	case err == nil:
		return done
	case errors.Is(err, errOff):
		return notRunning
	case errors.Is(err, errStranger):
		return stranger
	case errors.Is(err, syscall.ECONNREFUSED), strings.Contains(err.Error(), "connection was refused"):
		return refused
	case errors.Is(err, context.DeadlineExceeded), errors.Is(err, os.ErrDeadlineExceeded), strings.Contains(err.Error(), "timed out"):
		return timedOut
	}
	return unreachable
}

//export lc_node_start
func lc_node_start(folder, name, control *C.char) C.int {
	mu.Lock()
	defer mu.Unlock()
	if node != nil {
		return done
	}
	n, err := Start(C.GoString(folder), C.GoString(name), C.GoString(control), nil)
	if err != nil {
		return unreachable
	}
	node = n
	return done
}

//export lc_node_stop
func lc_node_stop() {
	mu.Lock()
	defer mu.Unlock()
	if node != nil {
		node.Close()
		base += node.Wait(0, 0).Seq
		node = nil
	}
}

//export lc_node_wait
func lc_node_wait(seen C.uint64_t, milliseconds C.int) *C.char {
	n, base := current()
	v := View{Seq: base, State: "Off"}
	d := time.Duration(milliseconds) * time.Millisecond
	if n != nil {
		had := uint64(0)
		if uint64(seen) > base {
			had = uint64(seen) - base
		}
		v = n.Wait(had, d)
		v.Seq += base
	}
	b, err := json.Marshal(v)
	if err != nil {
		return nil
	}
	return C.CString(string(b))
}

//export lc_node_free
func lc_node_free(text *C.char) { C.free(unsafe.Pointer(text)) }

//export lc_node_sign_in
func lc_node_sign_in() C.int {
	n, _ := current()
	if n == nil {
		return notRunning
	}
	return code(n.SignIn())
}

//export lc_node_sign_out
func lc_node_sign_out(milliseconds C.int) C.int {
	n, _ := current()
	if n == nil {
		return notRunning
	}
	return code(n.SignOut(time.Duration(milliseconds) * time.Millisecond))
}

//export lc_node_wake
func lc_node_wake(way *C.char) {
	if n, _ := current(); n != nil {
		n.Wake(C.GoString(way))
	}
}

// AddressLen is the room for an address as text, with the 0 at its end.
const addressLen = 64

//export lc_node_dial
func lc_node_dial(host *C.char, port C.uint16_t, milliseconds C.int, socket C.int, address *C.char) C.int {
	n, _ := current()
	if n == nil {
		syscall.Close(int(socket))
		return notRunning
	}
	ip, err := n.Dial(C.GoString(host), uint16(port), time.Duration(milliseconds)*time.Millisecond, int(socket))
	if err != nil {
		return code(err)
	}
	out := unsafe.Slice((*byte)(unsafe.Pointer(address)), addressLen)
	out[copy(out[:addressLen-1], ip.WithZone("").String())] = 0
	return done
}

//export lc_node_udp
func lc_node_udp(host *C.char, own, port C.uint16_t, socket C.int) C.int32_t {
	n, _ := current()
	if n == nil {
		syscall.Close(int(socket))
		return 0
	}
	id, err := n.UDP(C.GoString(host), uint16(own), uint16(port), int(socket))
	if err != nil {
		return 0
	}
	return C.int32_t(id)
}

//export lc_node_udp_end
func lc_node_udp_end(id C.int32_t) {
	if n, _ := current(); n != nil {
		n.EndUDP(int32(id))
	}
}

//export lc_node_rtt
func lc_node_rtt(host *C.char) C.int64_t {
	if n, _ := current(); n != nil {
		return C.int64_t(n.RTT(C.GoString(host)))
	}
	return 0
}
