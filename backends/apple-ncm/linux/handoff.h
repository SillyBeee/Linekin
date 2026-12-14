#ifndef LINEKIN_HANDOFF_H
#define LINEKIN_HANDOFF_H
#include <stdint.h>

/* One request belongs to one still-running udev USB-device add event. */
struct arrival {
    char port[48];
    unsigned bus, address;
    int64_t expires_ms;
};
int arrival_notify(void);
int arrival_listen(void);
int arrival_accept(int listener, struct arrival *event);
int arrival_current(int client, const struct arrival *event);
int arrival_open(const struct arrival *event);
int arrival_idle(const struct arrival *event, unsigned config, unsigned ctrl);
int arrival_driver(int fd, unsigned interface); /* 0 = unbound, 1 = cdc_ncm, -1 = conflict/error */
int arrival_claim(int fd, unsigned interface);
void arrival_release(int fd, unsigned interface);
#endif
