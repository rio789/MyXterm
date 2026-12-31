#include "legacy.h"

#include <pthread.h>
#include <string.h>

#include <freerdp/error.h>
#include <freerdp/freerdp.h>
#include <freerdp/event.h>
#include <freerdp/gdi/gdi.h>
#include <freerdp/input.h>
#include <freerdp/settings.h>
#include <freerdp/update.h>
#include <winpr/crt.h>
#include <winpr/synch.h>
#include <winpr/wlog.h>

enum { MAX_DESKTOP = 4096, POLL_MS = 12 };

typedef struct
{
    rdpContext context;
    void *user;
    void (*paint)(void *, const uint8_t *, uint32_t, uint16_t, uint16_t);
    void *login;
    const char *username;
    const char *domain;
    JettyLegacyPassword password;
    bool login_pending;
    bool login_failed;
    bool input_failed;
} LegacySession;

static pthread_once_t logging_once = PTHREAD_ONCE_INIT;
static bool logging_ready;

static void setup_logging(void)
{
    /* The helper owns this process-wide logger. Stdout carries framed IPC. */
    wLog *log = WLog_GetRoot();
    if (!log || !WLog_SetLogAppenderType(log, WLOG_APPENDER_CONSOLE))
        return;

    wLogAppender *appender = WLog_GetLogAppender(log);
    logging_ready = appender && WLog_ConfigureAppender(appender, "outputstream", "stderr");
}

static void put_error(uint32_t *error, uint32_t code)
{
    if (error)
        *error = code;
}

static uint32_t last_error(rdpContext *context, uint32_t fallback)
{
    const uint32_t code = freerdp_get_last_error(context);
    return code == FREERDP_ERROR_SUCCESS ? fallback : code;
}

static bool valid_size(uint32_t width, uint32_t height)
{
    return width > 0 && width <= MAX_DESKTOP && height > 0 && height <= MAX_DESKTOP;
}

static BOOL end_paint(rdpContext *context)
{
    LegacySession *session = (LegacySession *)context;
    const rdpGdi *gdi = context->gdi;
    if (!gdi || !gdi->primary || !gdi->primary_buffer ||
        !valid_size((uint32_t)gdi->width, (uint32_t)gdi->height) ||
        gdi->stride < (uint32_t)gdi->width * 4)
        return FALSE;

    session->paint(session->user, gdi->primary_buffer, gdi->stride,
                   (uint16_t)gdi->width, (uint16_t)gdi->height);
    return TRUE;
}

static BOOL desktop_resize(rdpContext *context)
{
    const uint32_t width = freerdp_settings_get_uint32(context->settings, FreeRDP_DesktopWidth);
    const uint32_t height = freerdp_settings_get_uint32(context->settings, FreeRDP_DesktopHeight);
    return context->gdi && valid_size(width, height) && gdi_resize(context->gdi, width, height);
}

bool jetty_legacy_set_password(void *settings, const char *password, size_t length)
{
    return freerdp_settings_set_string_len(settings, FreeRDP_Password, password, length);
}

static void wipe_password(rdpSettings *settings)
{
    char *password = freerdp_settings_get_string_writable(settings, FreeRDP_Password);
    if (password)
        SecureZeroMemory(password, strlen(password));
}

static bool encrypted_client_info(rdpSettings *settings)
{
    if (!freerdp_settings_get_bool(settings, FreeRDP_UseRdpSecurityLayer) ||
        freerdp_settings_get_uint32(settings, FreeRDP_EncryptionMethods) == ENCRYPTION_METHOD_NONE)
        return false;

    switch (freerdp_settings_get_uint32(settings, FreeRDP_EncryptionLevel))
    {
        /* LOW still encrypts client-to-server traffic. */
        case ENCRYPTION_LEVEL_LOW:
        case ENCRYPTION_LEVEL_CLIENT_COMPATIBLE:
        case ENCRYPTION_LEVEL_HIGH:
        case ENCRYPTION_LEVEL_FIPS:
            return true;
        default:
            return false;
    }
}

static void connection_state_changed(void *context, const StateChangedEventArgs *event)
{
    LegacySession *session = context;
    rdpSettings *settings = session->context.settings;
    if (event->oldState == CONNECTION_STATE_SECURE_SETTINGS_EXCHANGE)
    {
        wipe_password(settings);
        return;
    }
    if (event->newState != CONNECTION_STATE_SECURE_SETTINGS_EXCHANGE || !session->login_pending)
        return;

    /* FreeRDP enters this state after establishing the Standard RDP keys and just before Client Info. */
    session->login_pending = false;
    session->login_failed = !encrypted_client_info(settings) ||
                            !session->password(session->login, settings) ||
                            !freerdp_settings_set_bool(settings, FreeRDP_AutoLogonEnabled, TRUE) ||
                            !freerdp_settings_set_string(settings, FreeRDP_Domain, session->domain) ||
                            !freerdp_settings_set_string(settings, FreeRDP_Username, session->username);
    if (session->login_failed)
    {
        wipe_password(settings);
        /* This notification has no return value. Abort via FreeRDP's connection API. */
        const BOOL aborted = freerdp_abort_connect_context(&session->context);
        if (!aborted)
            freerdp_set_last_error_if_not(&session->context, FREERDP_ERROR_CONNECT_CANCELLED);
    }
}

static BOOL post_connect(freerdp *instance)
{
    rdpContext *context = instance->context;
    rdpSettings *settings = context->settings;
    LegacySession *session = (LegacySession *)context;
    if (session->login_pending || session->login_failed)
    {
        freerdp_set_last_error_if_not(context, FREERDP_ERROR_CONNECT_CANCELLED);
        return FALSE;
    }
    /* FreeRDP exposes the negotiated GCC Security Data by PostConnect. */
    if (!freerdp_settings_get_bool(settings, FreeRDP_UseRdpSecurityLayer) ||
        freerdp_settings_get_uint32(settings, FreeRDP_EncryptionLevel) == ENCRYPTION_LEVEL_NONE)
    {
        freerdp_set_last_error_if_not(context, FREERDP_ERROR_SECURITY_NEGO_CONNECT_FAILED);
        return FALSE;
    }

    if (!valid_size(freerdp_settings_get_uint32(settings, FreeRDP_DesktopWidth),
                    freerdp_settings_get_uint32(settings, FreeRDP_DesktopHeight)) ||
        !gdi_init(instance, PIXEL_FORMAT_BGRA32))
        return FALSE;

    context->update->DesktopResize = desktop_resize;
    context->update->EndPaint = end_paint;
    return TRUE;
}

static BOOL refuse_redirect(freerdp *instance)
{
    freerdp_set_last_error_if_not(instance->context, FREERDP_ERROR_CONNECT_CANCELLED);
    return FALSE;
}

static bool configure(rdpSettings *settings, const char *host, uint16_t port, uint16_t width,
                      uint16_t height)
{
    const FreeRDP_Settings_Keys_Bool disabled[] = {
        FreeRDP_TlsSecurity,
        FreeRDP_NlaSecurity,
        FreeRDP_ExtSecurity,
        FreeRDP_RdstlsSecurity,
        FreeRDP_AadSecurity,
        FreeRDP_AutoLogonEnabled,
        FreeRDP_AutoReconnectionEnabled,
        FreeRDP_GatewayEnabled,
        FreeRDP_SupportMultitransport,
        FreeRDP_SupportDynamicChannels,
        FreeRDP_SupportGraphicsPipeline,
        FreeRDP_DeviceRedirection,
        FreeRDP_RedirectClipboard,
        FreeRDP_AudioPlayback,
        FreeRDP_AudioCapture,
        FreeRDP_RemoteConsoleAudio,
        FreeRDP_AsyncUpdate,
        FreeRDP_AsyncChannels,
    };
    for (size_t i = 0; i < sizeof(disabled) / sizeof(disabled[0]); ++i)
    {
        if (!freerdp_settings_set_bool(settings, disabled[i], FALSE))
            return false;
    }

    return freerdp_settings_set_string(settings, FreeRDP_ServerHostname, host) &&
           freerdp_settings_set_string(settings, FreeRDP_ActionScript, NULL) &&
           freerdp_settings_set_uint32(settings, FreeRDP_ServerPort, port) &&
           freerdp_settings_set_uint32(settings, FreeRDP_DesktopWidth, width) &&
           freerdp_settings_set_uint32(settings, FreeRDP_DesktopHeight, height) &&
           freerdp_settings_set_uint32(settings, FreeRDP_ColorDepth, 32) &&
           freerdp_settings_set_uint32(settings, FreeRDP_ProxyType, PROXY_TYPE_IGNORE) &&
           freerdp_settings_set_bool(settings, FreeRDP_RdpSecurity, TRUE) &&
           freerdp_settings_set_bool(settings, FreeRDP_UseRdpSecurityLayer, TRUE) &&
           freerdp_settings_set_bool(settings, FreeRDP_SupportErrorInfoPdu, TRUE) &&
           freerdp_settings_set_bool(settings, FreeRDP_SoftwareGdi, TRUE);
}

static void free_instance(freerdp *instance)
{
    gdi_free(instance);
    freerdp_context_free(instance);
    freerdp_free(instance);
}

void *jetty_legacy_open(const char *host, uint16_t port, uint16_t width, uint16_t height,
                       void *user, void (*paint)(void *, const uint8_t *, uint32_t, uint16_t,
                                                 uint16_t),
                       const char *username, const char *domain, void *login,
                       JettyLegacyPassword password, uint32_t *error)
{
    put_error(error, FREERDP_ERROR_PRE_CONNECT_FAILED);
    if (!host || !*host || !port || !valid_size(width, height) || !paint)
        return NULL;

    if (pthread_once(&logging_once, setup_logging) != 0 || !logging_ready)
        return NULL;

    freerdp *instance = freerdp_new();
    if (!instance)
    {
        put_error(error, FREERDP_ERROR_OUT_OF_MEMORY);
        return NULL;
    }
    instance->ContextSize = sizeof(LegacySession);
    instance->Redirect = refuse_redirect;
    instance->PostConnect = post_connect;
    /* Leave LoadChannels and credential callbacks unset. */
    if (!freerdp_context_new(instance))
    {
        freerdp_free(instance);
        return NULL;
    }

    LegacySession *session = (LegacySession *)instance->context;
    session->user = user;
    session->paint = paint;
    session->username = username;
    session->domain = domain;
    session->login = login;
    session->password = password;
    session->login_pending = password != NULL;
    if (!configure(session->context.settings, host, port, width, height) ||
        (password &&
         PubSub_SubscribeStateChanged(session->context.pubSub, connection_state_changed) < 0))
    {
        free_instance(instance);
        return NULL;
    }

    const BOOL connected = freerdp_connect(instance);
    if (password)
    {
        wipe_password(session->context.settings);
        session->username = NULL;
        session->domain = NULL;
        session->login = NULL;
        session->password = NULL;
    }
    if (!connected)
    {
        put_error(error, last_error(&session->context, FREERDP_ERROR_CONNECT_UNDEFINED));
        free_instance(instance);
        return NULL;
    }

    put_error(error, FREERDP_ERROR_SUCCESS);
    return session;
}

static int poll_result(rdpContext *context, bool failed, uint32_t *error)
{
    const uint32_t code = freerdp_get_last_error(context);
    put_error(error, code);
    switch (code)
    {
        case FREERDP_ERROR_RPC_INITIATED_DISCONNECT:
        case FREERDP_ERROR_RPC_INITIATED_LOGOFF:
        case FREERDP_ERROR_RPC_INITIATED_DISCONNECT_BY_USER:
        case FREERDP_ERROR_LOGOFF_BY_USER:
        case MAKE_FREERDP_ERROR(ERRINFO, ERRINFO_PEER_DISCONNECTED):
            return 0;
        case FREERDP_ERROR_SUCCESS:
            if (failed)
            {
                put_error(error, FREERDP_ERROR_CONNECT_TRANSPORT_FAILED);
                return -1;
            }
            return freerdp_shall_disconnect_context(context) ? 0 : 1;
        default:
            return -1;
    }
}

int jetty_legacy_poll(void *handle, uint32_t *error)
{
    LegacySession *session = handle;
    if (!session)
    {
        put_error(error, FREERDP_ERROR_CONNECT_UNDEFINED);
        return -1;
    }

    rdpContext *context = &session->context;
    int result = poll_result(context, session->input_failed, error);
    if (result != 1)
        return result;

    HANDLE events[MAXIMUM_WAIT_OBJECTS];
    const DWORD count = freerdp_get_event_handles(context, events, MAXIMUM_WAIT_OBJECTS);
    if (!count)
        return poll_result(context, true, error);

    const DWORD wait = WaitForMultipleObjects(count, events, FALSE, POLL_MS);
    if (wait == WAIT_FAILED)
        return poll_result(context, true, error);
    return poll_result(context, !freerdp_check_event_handles(context), error);
}

void jetty_legacy_key(void *handle, uint16_t scancode, bool down)
{
    LegacySession *session = handle;
    if (!session)
        return;

    UINT16 flags = down ? 0 : KBD_FLAGS_RELEASE;
    if ((scancode >> 8) == 0xe0)
        flags |= KBD_FLAGS_EXTENDED;
    if ((scancode >> 8) == 0xe1)
        flags |= KBD_FLAGS_EXTENDED1;
    if (!freerdp_input_send_keyboard_event(session->context.input, flags, (uint8_t)scancode))
        session->input_failed = true;
}

void jetty_legacy_unicode(void *handle, uint16_t unit, bool down)
{
    LegacySession *session = handle;
    if (session && !freerdp_input_send_unicode_keyboard_event(session->context.input,
                                                              down ? 0 : KBD_FLAGS_RELEASE, unit))
        session->input_failed = true;
}

void jetty_legacy_pointer(void *handle, uint16_t flags, uint16_t x, uint16_t y, bool extended)
{
    LegacySession *session = handle;
    if (!session)
        return;

    rdpInput *input = session->context.input;
    const BOOL sent = extended ? freerdp_input_send_extended_mouse_event(input, flags, x, y)
                               : freerdp_input_send_mouse_event(input, flags, x, y);
    if (!sent)
        session->input_failed = true;
}

void jetty_legacy_sync(void *handle, uint32_t flags)
{
    LegacySession *session = handle;
    if (session && !freerdp_input_send_synchronize_event(session->context.input, flags))
        session->input_failed = true;
}

void jetty_legacy_close(void *handle)
{
    LegacySession *session = handle;
    if (!session)
        return;

    freerdp *instance = session->context.instance;
    freerdp_disconnect(instance);
    free_instance(instance);
}
