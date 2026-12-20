/* n4glue: thin C layer between UxPlay's lib (raop/dnssd) and Rust. */
#ifndef N4GLUE_H
#define N4GLUE_H
#include <stdint.h>
#include <stdbool.h>
typedef struct {
    void *ctx;
    void (*video)(void *ctx, const uint8_t *data, int len, int nal_count, bool is_h265, uint64_t ntp_local);
    void (*audio)(void *ctx, const uint8_t *data, int len, uint8_t ct, uint64_t ntp_local);
    void (*video_size)(void *ctx, int codec, int width, int height);
    void (*conn)(void *ctx, int event); /* 1=init 2=destroy 3=reset 4=video_flush 5=audio_flush */
    void (*log)(void *ctx, int level, const char *msg);
    void (*volume)(void *ctx, float db); /* AirPlay volume: -144 = mute, else -30..0 dB */
} n4_callbacks;
/* returns 0 on success; *port_out = raop/airplay TCP port */
int n4_start(const char *name, const uint8_t hw_addr[6], const char *keyfile,
             int width, int height, int fps, const n4_callbacks *cbs, unsigned short *port_out);
void n4_stop(void);
#endif
