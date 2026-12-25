// The shared Rust core, for the iPad app. Written by hand to match
// src/ffi.rs, which explains each call; a test there compares the two.
//
// - RrStr is borrowed: it only has to stay valid during the call.
// - RrBytes belongs to the caller, who gives it back with rr_bytes_free.
// - Screens and imports are numbers. An old number is safe and gives an error.
// - Calls marked "slow" wait for the network, a key derivation or a person:
//   never make them on the main thread. The others are quick.

#ifndef RUSTREMOTE_H
#define RUSTREMOTE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

enum {
    RR_OK = 0,
    RR_ERROR = 1,
    RR_WRONG_PASSWORD = 2,
    RR_NEEDS_PASSKEY = 3,
    RR_CANCELLED = 4,
    RR_LOCKED = 5,
    RR_NEEDS_CODE = 6,
    RR_WAIT = 7,
    RR_NEEDS_LOGIN = 8,
    RR_NOT_YET = 9,
    RR_PANIC = 99,
};

typedef struct { const uint8_t *data; size_t len; } RrStr;
typedef struct { uint8_t *data; size_t len; } RrBytes;
typedef struct { int32_t status; RrBytes body; } RrReply;

void rr_bytes_free(RrBytes b);
void rr_start(void);

// Vault
RrReply rr_vault_state(void);
RrReply rr_vault_create(RrStr password);            // slow
RrReply rr_vault_open(RrStr password, RrStr code);  // slow
RrReply rr_vault_open_passkey(void);                // slow
RrReply rr_vault_add_passkey(void);                 // slow
RrReply rr_vault_remove_passkey(size_t index);
RrReply rr_vault_set_auto_lock(uint32_t minutes);
void rr_vault_lock(void);

// Sessions and shared logins
RrReply rr_sessions(void);
RrReply rr_session_save(RrStr json, RrStr password);
RrReply rr_session_delete(RrStr id);
RrReply rr_session_forget_password(RrStr id);
RrReply rr_session_set_key(RrStr id, RrStr key);
RrReply rr_session_forget_server(RrStr id);
RrReply rr_credential_save(RrStr json, RrStr password);
RrReply rr_credential_delete(RrStr id);
RrReply rr_folder_rename(RrStr from, RrStr to);

// Importing a file exported by the desktop app
RrReply rr_import_open(RrStr file, RrStr password, RrStr code);  // slow
RrReply rr_import_apply(uint64_t id, bool replace);
void rr_import_close(uint64_t id);

// Computers on the user's Tailscale network
// Sends one HTTPS request, waits for it and returns the status (0: no answer).
// post and bearer may have no data: then it is a GET, or without that header.
typedef uint16_t (*RrWeb)(void *context, RrStr url, RrStr post, RrStr bearer, uint32_t timeout_seconds, void *answer);
bool rr_answer_add(void *answer, RrStr part);  // only inside RrWeb
RrReply rr_tailnet_set_key(RrStr key);
RrReply rr_tailnet_state(void);
RrReply rr_tailnet_refresh(RrStr own, bool by_hand, RrWeb web, void *context);  // slow
RrReply rr_nearby(RrStr heard, RrStr known);

// Connections that show a screen
enum { RR_WAKE_STATE = 0, RR_WAKE_PICTURE = 1 };
enum { RR_CLIP_NOT_ALLOWED = 0, RR_CLIP_SENT = 1, RR_CLIP_TYPE = 2 };  // type it: the clipboard can't be reached
// The callbacks must not call back into the core. RrWake comes from any thread.
typedef void (*RrWake)(void *context, int32_t what);
typedef void (*RrSize)(void *context, size_t width, size_t height);
typedef void (*RrRect)(void *context, size_t x, size_t y, size_t width, size_t height, const uint32_t *pixels, size_t stride);
typedef void (*RrCursor)(void *context, size_t width, size_t height, size_t hot_x, size_t hot_y, const uint32_t *pixels);

RrReply rr_screen_open(RrStr json, RrStr username, RrStr password, bool remember, RrWake wake, void *context);
RrReply rr_screen_state(uint64_t screen);
bool rr_screen_frame(uint64_t screen, void *context, RrSize size, RrRect rect);
void rr_screen_redraw(uint64_t screen);
bool rr_screen_cursor(uint64_t screen, void *context, RrCursor cursor);
void rr_screen_pointer(uint64_t screen, uint8_t buttons, uint16_t x, uint16_t y);
void rr_screen_scroll(uint64_t screen, float dx, float dy);
void rr_screen_key(uint64_t screen, bool down, uint32_t keysym);  // VNC
void rr_screen_press(uint64_t screen, uint16_t usage, bool down, uint8_t mods, RrStr typed, RrStr base);  // the others
void rr_screen_resize(uint64_t screen, uint32_t width, uint32_t height, uint32_t scale, uint16_t cols, uint16_t rows);
bool rr_screen_answer(uint64_t screen, uint64_t question, int32_t answer, RrStr typed);
RrReply rr_screen_terminal(uint64_t screen, uint64_t since);
void rr_screen_text(uint64_t screen, RrStr typed);
void rr_screen_release_all(uint64_t screen);
int32_t rr_screen_send_clipboard(uint64_t screen, RrStr clip);  // RR_CLIP_...
RrBytes rr_screen_take_clipboard(uint64_t screen);
void rr_screen_set_visible(uint64_t screen, bool visible);
void rr_screen_close(uint64_t screen);

bool rr_host_is_private(RrStr host);

// "Your devices": the same sessions and logins as on the user's computers.
// Start it after each unlock; rr_vault_lock ends it. The callback says that
// sessions or logins came in.
RrReply rr_sync_start(RrWake wake, void *context);
void rr_sync_stop(void);
RrReply rr_sync_state(void);
RrReply rr_sync_join(RrStr address, RrStr code, RrStr name);  // slow
RrReply rr_sync_on(RrStr name);
RrReply rr_sync_off(void);
RrReply rr_sync_start_over(void);
void rr_sync_now(void);
void rr_sync_dismiss(void);
RrReply rr_sync_remove(RrStr id);
RrReply rr_sync_deleted(void);
RrReply rr_sync_bring_back(RrStr version);
RrReply rr_sync_network(void);

#endif
