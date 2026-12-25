// Tells a simulated iPad that it was turned, as a person would: simctl can't.
// Runs inside the simulator (simctl spawn). 3: the top is on the left, 1: upright.
#include <mach/mach.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

// Not in the headers for iOS.
kern_return_t bootstrap_look_up(mach_port_t, const char *, mach_port_t *);
const char *bootstrap_strerror(kern_return_t);

int main(int argc, char **argv) {
    mach_port_t port = 0;
    kern_return_t e = bootstrap_look_up(bootstrap_port, "PurpleWorkspacePort", &port);
    if (e) return fprintf(stderr, "no port: %s\n", bootstrap_strerror(e)), 1;
    union { mach_msg_header_t head; unsigned words[28]; } m;
    memset(&m, 0, sizeof m);
    m.head.msgh_bits = MACH_MSGH_BITS(MACH_MSG_TYPE_COPY_SEND, 0);
    m.head.msgh_size = 108;
    m.head.msgh_remote_port = port;
    m.head.msgh_id = 123;
    m.words[6] = 50 | 0x20000; // the device was turned; from outside
    m.words[18] = 4;           // the size of what follows
    m.words[19] = argc > 1 ? atoi(argv[1]) : 3;
    e = mach_msg(&m.head, MACH_SEND_MSG | MACH_SEND_TIMEOUT, 108, 0, MACH_PORT_NULL, 2000, MACH_PORT_NULL);
    if (e) fprintf(stderr, "not sent: %s\n", mach_error_string(e));
    return e != 0;
}
