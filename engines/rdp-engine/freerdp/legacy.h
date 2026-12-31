#ifndef JETTY_RDP_LEGACY_H
#define JETTY_RDP_LEGACY_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

/* All functions and callbacks run on the session's caller thread. Open can
 * call paint before returning. Paint receives a borrowed, full BGRA32 frame
 * valid until the callback returns, with at least stride * (height - 1)
 * + width * 4 readable bytes. Callbacks must not reenter the shim.
 * Open and poll optionally report a FreeRDP error code through error. */
typedef bool (*JettyLegacyPassword)(void *user, void *settings);

/* The password is copied into FreeRDP's settings during secure settings exchange. */
bool jetty_legacy_set_password(void *settings, const char *password, size_t length);

void *jetty_legacy_open(const char *host, uint16_t port, uint16_t width, uint16_t height,
                       void *user, void (*paint)(void *, const uint8_t *, uint32_t, uint16_t,
                                                 uint16_t),
                       const char *username, const char *domain, void *login,
                       JettyLegacyPassword password, uint32_t *error);
/* Returns 1 to continue, 0 on normal close, or -1 on failure. After a terminal
 * result, release the session with jetty_legacy_close. */
int jetty_legacy_poll(void *session, uint32_t *error);
/* Set 1 scancodes use 0xE0xx / 0xE1xx for extended keys. */
void jetty_legacy_key(void *session, uint16_t scancode, bool down);
void jetty_legacy_unicode(void *session, uint16_t unit, bool down);
void jetty_legacy_pointer(void *session, uint16_t flags, uint16_t x, uint16_t y, bool extended);
void jetty_legacy_sync(void *session, uint32_t flags);
void jetty_legacy_close(void *session);

#endif
