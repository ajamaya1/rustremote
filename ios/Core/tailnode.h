// The small Tailscale device inside the app (ios/Tailscale, made with Tailscale's
// own library). There is one at most. Texts end with a 0. Everything may be
// called from any thread; what waits is marked.
#ifndef TAILNODE_H
#define TAILNODE_H
#include <stdint.h>

#define LC_NODE_DONE 0
#define LC_NODE_NOT_RUNNING 1  // off, or not signed in
#define LC_NODE_STRANGER 2     // no such computer in the network
#define LC_NODE_REFUSED 3
#define LC_NODE_TIMED_OUT 4
#define LC_NODE_UNREACHABLE 5  // or anything else that went wrong

#pragma clang assume_nonnull begin
#if __cplusplus
extern "C" {
#endif

// Keeps everything in the folder, also this device's private key. control is
// empty for the real Tailscale. Waits a moment.
int32_t lc_node_start(const char *folder, const char *name, const char *control);
void lc_node_stop(void);  // waits a moment

// Waits for news after number seen (0: none), and returns the state as JSON:
//   {"seq": 5, "state": "Running", "url": "", "problem": "", "name": "...",
//    "status": like "tailscale status --json", only while running}
// See View in node.go. Give it back with lc_node_free.
char *_Nullable lc_node_wait(uint64_t seen, int32_t milliseconds);
void lc_node_free(char *_Nullable text);

int32_t lc_node_sign_in(void);  // the page to sign in on comes with lc_node_wait
int32_t lc_node_sign_out(int32_t milliseconds);  // waits; stop and delete the folder afterwards
// After a sleep or a change of network. way: such as "en0", or empty.
void lc_node_wake(const char *way);

// For the Rust core, see RrNode in rustremote.h. A socket is taken over, also
// when the call fails. address has room for 64 bytes.
int32_t lc_node_dial(const char *host, uint16_t port, int32_t milliseconds, int32_t socket, char *address);
int32_t lc_node_udp(const char *host, uint16_t own, uint16_t port, int32_t socket);
void lc_node_udp_end(int32_t number);
int64_t lc_node_rtt(const char *host);

#if __cplusplus
}
#endif
#pragma clang assume_nonnull end
#endif
