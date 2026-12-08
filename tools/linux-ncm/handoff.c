/* The udev worker keeps the parent add event open while the service claims
 * the interfaces. Child net-device events are ordered after the parent. */
#include "handoff.h"
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/usbdevice_fs.h>
#include <net/if.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>

#ifndef USB_SYS
#define USB_SYS "/sys/bus/usb/devices"
#endif
#ifndef UDEV_DB
#define UDEV_DB "/run/udev/data"
#endif
#ifndef ARRIVAL_SOCKET
#define ARRIVAL_SOCKET "/run/linekin-ncm/arrival.sock"
#endif
#define WINDOW_MS 1800
static const struct sockaddr_un endpoint = {
    .sun_family = AF_UNIX, .sun_path = ARRIVAL_SOCKET
};
static int64_t now_ms(void)
{
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts)) return -1;
    return (int64_t)ts.tv_sec * 1000 + ts.tv_nsec / 1000000;
}
static int valid_port(const char *name)
{
    size_t n = strnlen(name, sizeof(((struct arrival *)0)->port));
    return n && n < sizeof(((struct arrival *)0)->port) &&
        name[0] >= '0' && name[0] <= '9' && strspn(name,"0123456789.-") == n;
}
static int env_is(const char *key, const char *want)
{
    const char *value = getenv(key);
    return value && !strcmp(value, want);
}
static unsigned env_number(const char *key)
{
    const char *s = getenv(key);
    if (!s || !*s || strlen(s) > 3 || strspn(s, "0123456789") != strlen(s)) return 0;
    unsigned n = (unsigned)atoi(s);
    return n <= 255 ? n : 0;
}
int arrival_notify(void)
{
    const char *path = getenv("DEVPATH");
    const char *port = path ? strrchr(path, '/') : NULL;
    if (geteuid() || !env_is("ACTION", "add") || !env_is("SUBSYSTEM", "usb") ||
        !env_is("DEVTYPE", "usb_device") || getenv("SYNTH_UUID") || !port || !valid_port(++port))
        return 0;
    struct arrival event = {.bus = env_number("BUSNUM"), .address = env_number("DEVNUM")};
    if (!event.bus || !event.address) return 0;
    strcpy(event.port, port);
    event.expires_ms = now_ms() + WINDOW_MS;
    int fd = socket(AF_UNIX, SOCK_SEQPACKET|SOCK_CLOEXEC|SOCK_NONBLOCK, 0);
    if (fd < 0) return 0;
    if (!connect(fd, (const void *)&endpoint, sizeof(endpoint)) &&
        send(fd, &event, sizeof(event), MSG_NOSIGNAL) == sizeof(event)) {
        struct pollfd reply = {.fd = fd, .events = POLLIN};
        /* A closed connection means the service finished its claim decision. */
        poll(&reply, 1, WINDOW_MS + 200);
    }
    close(fd);
    return 0;
}
int arrival_listen(void)
{
    int fd = socket(AF_UNIX, SOCK_SEQPACKET|SOCK_CLOEXEC|SOCK_NONBLOCK, 0);
    if (fd < 0) return -1;
    /* The caller holds the singleton lock and owns this private runtime directory. */
    if ((unlink(endpoint.sun_path) && errno != ENOENT) ||
        bind(fd, (const void *)&endpoint, sizeof(endpoint)) || listen(fd, 4)) {
        close(fd);
        return -1;
    }
    return fd;
}
int arrival_accept(int listener, struct arrival *event)
{
    struct ucred cred;
    socklen_t len = sizeof(cred);
    int fd = accept4(listener, NULL, NULL, SOCK_CLOEXEC|SOCK_NONBLOCK);
    if (fd < 0) return -1;
    struct pollfd ready = {.fd = fd, .events = POLLIN};
    if (getsockopt(fd, SOL_SOCKET, SO_PEERCRED, &cred, &len) || cred.uid ||
        poll(&ready, 1, 50) != 1 || recv(fd,event,sizeof(*event),MSG_TRUNC) != sizeof(*event) ||
        !event->bus || event->bus > 255 || !event->address || event->address > 127 ||
        !valid_port(event->port) || !arrival_current(fd, event)) {
        close(fd);
        return -1;
    }
    return fd;
}
int arrival_current(int client, const struct arrival *event)
{
    struct pollfd p = {.fd = client, .events = POLLIN};
    int64_t now = now_ms();
    return now >= 0 && event->expires_ms > now && event->expires_ms-now <= WINDOW_MS &&
        poll(&p, 1, 0) == 0;
}
static int number_at(int dir, const char *name, unsigned base, unsigned *out)
{
    char text[32], *end;
    int fd = openat(dir, name, O_RDONLY|O_CLOEXEC);
    if (fd < 0) return -1;
    ssize_t n = read(fd, text, sizeof(text)-1);
    close(fd);
    if (n <= 0 || n == (ssize_t)sizeof(text)-1) return -1;
    text[n] = 0;
    errno = 0;
    unsigned long value = strtoul(text,&end,base);
    if (errno || value > 0xffffffffUL || end == text || strcmp(end,"\n")) return -1;
    *out = (unsigned)value;
    return 0;
}
static int attr_eq(int dir, const char *name, unsigned base, unsigned expected)
{
    unsigned v;
    return !number_at(dir,name,base,&v) && v == expected;
}
/* All preflight operations use the kernel's USB topology, independently of
 * the event fields. Refuse ambiguous devices before assigning fixed names. */
int arrival_open(const struct arrival *event)
{
    DIR *root = opendir(USB_SYS);
    if (!root) return -1;
    int count = 0, matches = 0;
    struct dirent *de;
    while ((de = readdir(root))) {
        if (!valid_port(de->d_name)) continue;
        int dir = openat(dirfd(root),de->d_name,O_DIRECTORY|O_CLOEXEC);
        if (dir < 0) continue;
        if (attr_eq(dir,"idVendor",16,0x05ac) && attr_eq(dir,"idProduct",16,0x1905)) {
            count++;
            if (!strcmp(event->port,de->d_name) && attr_eq(dir,"busnum",10,event->bus) &&
                attr_eq(dir,"devnum",10,event->address)) matches++;
        }
        close(dir);
    }
    closedir(root);
    if (count != 1 || matches != 1) return -1;
    char path[64];
    snprintf(path,sizeof(path),"/dev/bus/usb/%03u/%03u",event->bus,event->address);
    return open(path,O_RDWR|O_CLOEXEC|O_NOFOLLOW);
}
static int unpublished_netdev(int netdir, const char *name)
{
    unsigned flags, index;
    int fd = openat(netdir,name,O_DIRECTORY|O_CLOEXEC);
    if (fd < 0) return 0;
    int ok = !number_at(fd,"flags",16,&flags) && !(flags & (IFF_UP|IFF_SLAVE|IFF_MASTER)) &&
             !number_at(fd,"ifindex",10,&index) && index;
    close(fd);
    if (!ok) return 0;
    int db = open(UDEV_DB,O_DIRECTORY|O_CLOEXEC);
    if (db < 0) return 0;
    char key[32];
    snprintf(key,sizeof(key),"n%u",index);
    struct stat st;
    int unpublished = fstatat(db,key,&st,AT_SYMLINK_NOFOLLOW) < 0 && errno == ENOENT;
    close(db);
    return unpublished;
}
int arrival_idle(const struct arrival *event, unsigned config, unsigned ctrl)
{
    char path[128];
    snprintf(path,sizeof(path),USB_SYS "/%s:%u.%u/net",event->port,config,ctrl);
    DIR *net = opendir(path);
    if (!net) return 0;
    int seen = 0;
    struct dirent *de;
    while ((de = readdir(net))) {
        if (de->d_name[0] == '.') continue;
        if (!unpublished_netdev(dirfd(net), de->d_name)) { seen = 0; break; }
        seen++;
    }
    closedir(net);
    return seen == 1;
}
int arrival_driver(int fd, unsigned interface)
{
    struct usbdevfs_getdriver d = {.interface = interface};
    if (ioctl(fd,USBDEVFS_GETDRIVER,&d)) return errno == ENODATA ? 0 : -1;
    return !strncmp(d.driver,"cdc_ncm",sizeof(d.driver)) ? 1 : -1;
}
int arrival_claim(int fd, unsigned interface)
{
    struct usbdevfs_disconnect_claim dc = {.interface=interface,
        .flags=USBDEVFS_DISCONNECT_CLAIM_IF_DRIVER, .driver="cdc_ncm"};
    unsigned request = USBDEVFS_DISCONNECT_CLAIM;
    return ioctl(fd,request,&dc);
}
void arrival_release(int fd, unsigned interface)
{
    unsigned request = USBDEVFS_RELEASEINTERFACE;
    (void)ioctl(fd,request,&interface);
}
