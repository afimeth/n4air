/* Mirrors uxplay.cpp init order: ntp_global_init -> dnssd_init -> raop_init/init2 -> httpd -> register. */
#include <stdio.h>
#include <string.h>
#include <stdlib.h>
#include "n4glue.h"
#include "raop.h"
#include "dnssd.h"
#include "logger.h"

static raop_t *g_raop;
static dnssd_t *g_dnssd;
static n4_callbacks g_cb;

static void cb_video(void *c, raop_ntp_t *n, video_decode_struct *d) {
    (void)c; (void)n;
    if (g_cb.video) g_cb.video(g_cb.ctx, d->data, d->data_len, d->nal_count, d->is_h265, d->ntp_time_remote);
}
static void cb_audio(void *c, raop_ntp_t *n, audio_decode_struct *d) {
    (void)c; (void)n;
    if (g_cb.audio) g_cb.audio(g_cb.ctx, d->data, d->data_len, d->ct, d->ntp_time_local);
}
static int cb_size(void *c, video_codec_t codec, unsigned short ws, unsigned short hs,
                   unsigned short x, unsigned short y, unsigned short w, unsigned short h) {
    (void)c; (void)ws; (void)hs; (void)x; (void)y;
    if (g_cb.video_size) g_cb.video_size(g_cb.ctx, (int)codec, w, h);
    return 0;
}
static void ev(int e) { if (g_cb.conn) g_cb.conn(g_cb.ctx, e); }
static void cb_conn_init(void *c) { (void)c; ev(1); }
static void cb_conn_destroy(void *c) { (void)c; ev(2); }
static void cb_conn_reset(void *c, int r) { (void)c; (void)r; ev(3); }
static void cb_video_reset(void *c, reset_type_t t) {
    (void)c;
    if (t == RESET_TYPE_HLS_SHUTDOWN || t == RESET_TYPE_HLS_EOS) {
        if (g_cb.video_stop) g_cb.video_stop(g_cb.ctx);
    } else if (t != RESET_TYPE_ON_VIDEO_PLAY) {
        ev(6);
    }
}
static void cb_video_flush(void *c) { (void)c; ev(4); }
static void cb_audio_flush(void *c) { (void)c; ev(5); }
static void cb_noop(void *c) { (void)c; }
static void cb_volume(void *c, float v) { (void)c; if (g_cb.volume) g_cb.volume(g_cb.ctx, v); }
static void cb_fmt(void *c, unsigned char *ct, unsigned short *spf, bool *us, bool *im, uint64_t *af) {
    (void)c; (void)ct; (void)spf; (void)us; (void)im; (void)af;
}
static void cb_client(void *c, char *id, char *model, char *name, bool *admit) {
    (void)c; (void)id;
    *admit = true;
    if (g_cb.client) g_cb.client(g_cb.ctx, name ? name : "", model ? model : "");
}
static void cb_log(void *c, int level, const char *msg) {
    (void)c; if (g_cb.log) g_cb.log(g_cb.ctx, level, msg);
}
static double cb_client_volume(void *c) { (void)c; return 0.0; }
static void cb_buf(void *c, const void *b, int l) { (void)c; (void)b; (void)l; }
static void cb_dacp_id(void *c, const char *a, const char *b) { (void)c; (void)a; (void)b; }
static void cb_progress(void *c, uint32_t *a, uint32_t *b, uint32_t *d) { (void)c; (void)a; (void)b; (void)d; }
static void cb_running(void *c, bool r) { (void)c; (void)r; }
static void cb_pin(void *c, char *pin) { (void)c; (void)pin; }
static void cb_register(void *c, const char *id, const char *pk, const char *name) { (void)c; (void)id; (void)pk; (void)name; }
static bool cb_check_register(void *c, const char *pk) { (void)c; (void)pk; return true; }
static const char *cb_passwd(void *c, int *len) { (void)c; *len = 0; return NULL; }

static void cb_play(void *c, const char *loc, const float pos) {
    (void)c;
    if (g_cb.video_play && loc) g_cb.video_play(g_cb.ctx, loc, pos);
}
static void cb_scrub(void *c, const float pos) {
    (void)c;
    if (g_cb.video_scrub) g_cb.video_scrub(g_cb.ctx, pos);
}
static void cb_rate(void *c, const float rate) {
    (void)c;
    if (g_cb.video_rate) g_cb.video_rate(g_cb.ctx, rate);
}
static void cb_stop(void *c) {
    (void)c;
    if (g_cb.video_stop) g_cb.video_stop(g_cb.ctx);
}
static void cb_playback(void *c, playback_info_t *p) {
    (void)c;
    memset(p, 0, sizeof *p);
    double dur = 0.0, pos = 0.0;
    float rate = 0.0f;
    bool ready = false, playing = false;
    if (g_cb.video_playback_info) {
        g_cb.video_playback_info(g_cb.ctx, &dur, &pos, &rate, &ready, &playing);
    }
    if (!playing) {
        p->duration = -1.0;
        p->position = -1.0;
        p->rate = 0.0f;
        p->ready_to_play = false;
        p->playback_buffer_empty = true;
        return;
    }
    p->duration = dur;
    p->position = pos;
    p->seek_start = 0.0;
    p->seek_duration = dur;
    p->rate = rate;
    p->ready_to_play = ready;
    p->playback_likely_to_keep_up = ready;
    p->playback_buffer_empty = !ready;
    p->playback_buffer_full = ready;
}
static float cb_playlist_remove(void *c) {
    (void)c;
    double dur = 0.0, pos = 0.0;
    float rate = 0.0f;
    bool ready = false, playing = false;
    if (g_cb.video_playback_info) {
        g_cb.video_playback_info(g_cb.ctx, &dur, &pos, &rate, &ready, &playing);
    }
    if (g_cb.video_rate) g_cb.video_rate(g_cb.ctx, 0.0f);
    return (float)pos;
}
static void cb_profile(void *c, const char **p) { (void)c; *p = NULL; }

int n4_start(const char *name, const uint8_t hw[6], const char *keyfile,
             int width, int height, int fps, int allow_h265,
             const n4_callbacks *cbs, unsigned short *port_out) {
    int err = 0;
    g_cb = *cbs;
    ntp_global_init();
    g_dnssd = dnssd_init(name, (int)strlen(name), (const char *)hw, 6, 0, &err);
    if (err || !g_dnssd) return 10 + err;
    dnssd_set_airplay_features(g_dnssd, 0, 1);               /* AirPlay video supported */
    dnssd_set_airplay_features(g_dnssd, 3, 0);               /* match UxPlay default */
    dnssd_set_airplay_features(g_dnssd, 4, 1);               /* HLS supported (YouTube/Safari) */
    dnssd_set_airplay_features(g_dnssd, 42, allow_h265 ? 1 : 0); /* HEVC when hw decoder exists */
    dnssd_set_airplay_features(g_dnssd, 27, 0);              /* no PIN pairing (UxPlay default) */

    raop_callbacks_t r;
    memset(&r, 0, sizeof r);
    r.video_process = cb_video;
    r.audio_process = cb_audio;
    r.video_set_codec_and_size = cb_size;
    r.conn_init = cb_conn_init;
    r.conn_destroy = cb_conn_destroy;
    r.conn_reset = cb_conn_reset;
    r.video_reset = cb_video_reset;
    r.video_flush = cb_video_flush;
    r.audio_flush = cb_audio_flush;
    r.video_pause = cb_noop;
    r.video_resume = cb_noop;
    r.conn_feedback = cb_noop;
    r.audio_set_volume = cb_volume;
    r.audio_get_format = cb_fmt;
    r.report_client_request = cb_client;
    r.audio_set_client_volume = cb_client_volume;
    r.audio_set_metadata = cb_buf;
    r.audio_set_coverart = cb_buf;
    r.audio_stop_coverart_rendering = cb_noop;
    r.audio_remote_control_id = cb_dacp_id;
    r.audio_set_progress = cb_progress;
    r.mirror_video_running = cb_running;
    r.display_pin = cb_pin;
    r.register_client = cb_register;
    r.check_register = cb_check_register;
    r.passwd = cb_passwd;
    r.export_dacp = cb_dacp_id;
    r.on_video_play = cb_play;
    r.on_video_scrub = cb_scrub;
    r.on_video_rate = cb_rate;
    r.on_video_stop = cb_stop;
    r.on_video_acquire_playback_info = cb_playback;
    r.on_video_playlist_remove = cb_playlist_remove;
    r.get_custom_profile = cb_profile;
    g_raop = raop_init(&r);
    if (!g_raop) return 20;
    raop_set_log_callback(g_raop, cb_log, NULL);
    raop_set_log_level(g_raop, LOGGER_INFO);
    char mac[18];
    snprintf(mac, sizeof mac, "%02x:%02x:%02x:%02x:%02x:%02x", hw[0], hw[1], hw[2], hw[3], hw[4], hw[5]);
    if (raop_init2(g_raop, 1, mac, keyfile)) return 21;
    raop_set_plist(g_raop, "width", width);
    raop_set_plist(g_raop, "height", height);
    raop_set_plist(g_raop, "refreshRate", fps);
    raop_set_plist(g_raop, "maxFPS", fps);
    raop_set_plist(g_raop, "h265Support", allow_h265 ? 1 : 0);
    raop_set_plist(g_raop, "hls", 1);
    unsigned short tcp[3] = {0, 0, 0}, udp[3] = {0, 0, 0};
    raop_set_tcp_ports(g_raop, tcp);
    raop_set_udp_ports(g_raop, udp);
    unsigned short port = raop_get_port(g_raop);
    if (raop_start_httpd(g_raop, &port) < 0) return 22;
    raop_set_port(g_raop, port);
    raop_set_dnssd(g_raop, g_dnssd);
    if ((err = dnssd_register_raop(g_dnssd, port))) return 30 + err;
    if ((err = dnssd_register_airplay(g_dnssd, port))) return 40 + err;
    *port_out = port;
    return 0;
}

void n4_stop(void) {
    if (g_dnssd) { dnssd_unregister_raop(g_dnssd); dnssd_unregister_airplay(g_dnssd); }
    if (g_raop) { raop_destroy(g_raop); g_raop = NULL; }
    if (g_dnssd) { dnssd_destroy(g_dnssd); g_dnssd = NULL; }
}
