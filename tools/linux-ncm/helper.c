#include "ncm.h"
#include "handoff.h"
#include <poll.h>
#include <libusb.h>
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <sys/file.h>
#include <time.h>
#include <unistd.h>

int tap_open(unsigned,const uint8_t [6]);
struct port {
    libusb_device_handle *h;
    int ctrl,data,alt,in,out,tap,claimed_ctrl,claimed_data,dead;
    int rx_pending,tx_pending;
    struct function f;
    struct limits limits;
    struct libusb_transfer *rx,*tx;
    uint8_t rxbuf[32768],txbuf[32768];
    unsigned seq;
};
static volatile sig_atomic_t stop;
static void terminate(int sig) { (void)sig; stop=1; }
static int class_request(void *arg,unsigned dir,unsigned req,unsigned value,uint8_t *p,unsigned n)
{
    struct port *s=arg;
    int rc=libusb_control_transfer(s->h,dir,req,value,s->ctrl,p,n,1000);
    if (rc<0) fprintf(stderr,"control %d request 0x%x: %s\n",s->ctrl,req,libusb_error_name(rc));
    return rc;
}
static int mapping(const struct libusb_config_descriptor *cfg,int ctrl,struct port *s)
{
    s->ctrl=ctrl; s->tap=-1;
    for (int i=0;i<cfg->bNumInterfaces;i++) {
        const struct libusb_interface_descriptor *a=cfg->interface[i].altsetting;
        if (cfg->interface[i].num_altsetting<1 || a->bInterfaceNumber!=ctrl ||
            a->bInterfaceClass!=2 || a->bInterfaceSubClass!=13 || a->bAlternateSetting ||
            ncm_function(a->extra,a->extra_length,ctrl,&s->f)) continue;
        s->data=s->f.data;
        for (int j=0;j<cfg->bNumInterfaces;j++) {
            const struct libusb_interface *iface=&cfg->interface[j];
            for (int k=0;k<iface->num_altsetting;k++) {
                a=&iface->altsetting[k];
                if (a->bInterfaceNumber!=s->data || a->bInterfaceClass!=10 ||
                    !a->bAlternateSetting) continue;
                int in=0,out=0;
                for (int e=0;e<a->bNumEndpoints;e++) {
                    const struct libusb_endpoint_descriptor *ep=&a->endpoint[e];
                    if ((ep->bmAttributes&3)!=LIBUSB_TRANSFER_TYPE_BULK) continue;
                    if (ep->bEndpointAddress&0x80) in=ep->bEndpointAddress;
                    else out=ep->bEndpointAddress;
                }
                if (in && out) { s->in=in; s->out=out; s->alt=a->bAlternateSetting; return 0; }
            }
        }
    }
    return -1;
}
static int get_mac(struct port *s,uint8_t mac[6])
{
    uint8_t text[32];
    if (libusb_get_string_descriptor_ascii(s->h,s->f.mac,text,sizeof(text))!=12) return -1;
    for (unsigned i=0;i<12;i++) {
        unsigned c=text[i]; int v;
        if (c>='0' && c<='9') v=c-'0';
        else if ((c|32)>='a' && (c|32)<='f') v=(c|32)-'a'+10;
        else return -1;
        if (!(i%2)) mac[i/2]=v<<4; else mac[i/2]|=v;
    }
    return !(mac[0]&1) && memcmp(mac,(uint8_t[6]){0},6) ? 0 : -1;
}
static void deliver(void *arg,const uint8_t *p,size_t n)
{
    struct port *s=arg;
    if (write(s->tap,p,n)<0 && errno!=EAGAIN && errno!=EINTR) s->dead=1;
}
static void LIBUSB_CALL received(struct libusb_transfer *t)
{
    struct port *s=t->user_data; s->rx_pending=0;
    if (s->dead) return;
    if (t->status!=LIBUSB_TRANSFER_COMPLETED) { s->dead=1; return; }
    ncm_decode(t->buffer,t->actual_length,deliver,s);
    if (!s->dead && libusb_submit_transfer(t)==0) s->rx_pending=1; else s->dead=1;
}
static void LIBUSB_CALL sent(struct libusb_transfer *t)
{
    struct port *s=t->user_data; s->tx_pending=0;
    if (t->status!=LIBUSB_TRANSFER_COMPLETED || t->actual_length!=t->length) s->dead=1;
}
static int start_port(struct port *s)
{
    uint8_t mac[6];
    if (get_mac(s,mac)) return -1;
    if (libusb_set_interface_alt_setting(s->h,s->data,0) ||
        ncm_negotiate(class_request,s,s->f.caps,&s->limits) ||
        libusb_set_interface_alt_setting(s->h,s->data,s->alt)) return -1;
    /* Directed, multicast, all-multicast and broadcast for discovery/IPv6. */
    if ((s->f.caps&1) && class_request(s,0x21,0x43,0x1e,NULL,0)) return -1;
    s->tap=tap_open(s->ctrl,mac);
    if (s->tap<0) { perror("create/configure TAP"); return -1; }
    s->rx=libusb_alloc_transfer(0); s->tx=libusb_alloc_transfer(0);
    if (!s->rx || !s->tx) return -1;
    libusb_fill_bulk_transfer(s->rx,s->h,s->in,s->rxbuf,s->limits.rx,received,s,0);
    libusb_fill_bulk_transfer(s->tx,s->h,s->out,s->txbuf,0,sent,s,2000);
    s->tx->flags|=LIBUSB_TRANSFER_ADD_ZERO_PACKET;
    if (libusb_submit_transfer(s->rx)) return -1;
    s->rx_pending=1;
    fprintf(stderr,"lk-ncm%d active: Union %d->%d alt %d endpoints %02x/%02x\n",
            s->ctrl,s->ctrl,s->data,s->alt,s->in,s->out);
    return 0;
}
static void cleanup(struct port *s)
{
    s->dead=1;
    if (s->rx_pending) libusb_cancel_transfer(s->rx);
    if (s->tx_pending) libusb_cancel_transfer(s->tx);
    while (s->rx_pending || s->tx_pending) libusb_handle_events(NULL);
    if (s->rx) libusb_free_transfer(s->rx);
    if (s->tx) libusb_free_transfer(s->tx);
    if (s->tap>=0) close(s->tap);
    if (s->claimed_data) libusb_release_interface(s->h,s->data);
    if (s->claimed_ctrl) libusb_release_interface(s->h,s->ctrl);
}
static void pump(struct port *s)
{
    uint8_t frame[FRAME_MAX+1];
    if (s->tx_pending) return;
    ssize_t n=read(s->tap,frame,sizeof(frame));
    if (n<0) { if (errno!=EAGAIN && errno!=EINTR) s->dead=1; return; }
    int len=ncm_encode(s->txbuf,sizeof(s->txbuf),&s->limits,s->seq++,frame,n);
    if (len<0) return;
    s->tx->length=len;
    if (libusb_submit_transfer(s->tx)) s->dead=1; else s->tx_pending=1;
}
/* Preflight both functions before taking either. For an arrival, claim on the
 * wrapped usbfs fd so IF_DRIVER and libusb share the same kernel ownership. */
static void session(libusb_device_handle *h, int fd, int client, const struct arrival *event)
{
    libusb_device *dev=libusb_get_device(h);
    struct libusb_device_descriptor desc;
    struct port p[2]={{.tap=-1,.h=h},{.tap=-1,.h=h}};
    int native[2]={0}, restore[2]={0};
    struct libusb_config_descriptor *cfg=NULL;
    if (libusb_get_device_descriptor(dev,&desc) || desc.idVendor!=0x05ac || desc.idProduct!=0x1905 ||
        libusb_get_active_config_descriptor(dev,&cfg)) goto done;
    unsigned config=cfg->bConfigurationValue;
    int invalid=mapping(cfg,0,&p[0]) || mapping(cfg,2,&p[1]) || p[0].data==p[1].data ||
        p[0].data==2 || p[1].data==0;
    libusb_free_config_descriptor(cfg);
    if (invalid) goto done;
    for (int i=0;i<2;i++) {
        if (!event) {
            if (libusb_kernel_driver_active(h,p[i].ctrl)!=0 ||
                libusb_kernel_driver_active(h,p[i].data)!=0) goto done;
        } else {
            native[i]=arrival_driver(fd,p[i].ctrl);
            if (native[i]<0 || arrival_driver(fd,p[i].data)!=native[i] ||
                (native[i] && !arrival_idle(event,config,p[i].ctrl))) goto done;
        }
    }
    for (int i=0;i<2;i++) {
        if (native[i]) {
            if (!arrival_current(client,event) || !arrival_idle(event,config,p[i].ctrl)) goto done;
            /* Even if the claim half fails after disconnect, reprobe on cleanup. */
            restore[i]=1;
            if (arrival_claim(fd,p[i].ctrl)) goto done;
        }
        if (libusb_claim_interface(h,p[i].ctrl)) {
            if (native[i]) arrival_release(fd,p[i].ctrl);
            goto done;
        }
        p[i].claimed_ctrl=1;
        if (libusb_claim_interface(h,p[i].data)) goto done;
        p[i].claimed_data=1;
    }
    if (client>=0) { close(client); client=-1; }
    if (start_port(&p[0]) || start_port(&p[1])) { fprintf(stderr,"NCM setup incomplete; releasing pair\n"); goto done; }
    while (!stop && !p[0].dead && !p[1].dead) {
        struct timeval wait={0,1000};
        pump(&p[0]); pump(&p[1]);
        int rc=libusb_handle_events_timeout(NULL,&wait);
        if (rc<0 && rc!=LIBUSB_ERROR_INTERRUPTED) break;
    }
done:
    cleanup(&p[1]); cleanup(&p[0]);
    for (int i=0;i<2;i++) if (restore[i] && arrival_driver(fd,p[i].ctrl)==0) {
        int rc=libusb_attach_kernel_driver(h,p[i].ctrl);
        fprintf(stderr,"restore kernel driver on interface %d: %s\n",p[i].ctrl,libusb_error_name(rc));
    }
    if (client>=0) close(client);
    libusb_close(h);
}
int main(int argc,char **argv)
{
    if (argc==2 && !strcmp(argv[1],"--arrival")) return arrival_notify();
    if (argc!=1) return 2;
    int lock=open("/run/linekin-ncm/helper.lock",O_CREAT|O_RDWR|O_CLOEXEC|O_NOFOLLOW,0600);
    if (lock<0 || flock(lock,LOCK_EX|LOCK_NB)<0) { perror("NCM singleton lock"); return 1; }
    signal(SIGINT,terminate); signal(SIGTERM,terminate);
    int listener=arrival_listen();
    if (listener<0) { perror("NCM arrival socket"); return 1; }
    if (libusb_init(NULL)) return 1;
    libusb_device *previous=NULL;
    while (!stop) {
        libusb_device **list=NULL,*match=NULL;
        ssize_t n=libusb_get_device_list(NULL,&list);
        for (ssize_t i=0;i<n;i++) {
            struct libusb_device_descriptor d;
            if (!libusb_get_device_descriptor(list[i],&d) && d.idVendor==0x05ac && d.idProduct==0x1905) {
                if (match) { match=NULL; break; } /* ambiguous physical peer */
                match=list[i];
            }
        }
        /* Two consecutive enumerations leave a probe window for native drivers. */
        if (match && match==previous) {
            libusb_device_handle *h=NULL;
            if (!libusb_open(match,&h)) session(h,-1,-1,NULL);
        }
        if (match) libusb_ref_device(match);
        if (previous) libusb_unref_device(previous);
        previous=match;
        if (list) libusb_free_device_list(list,1);
        struct pollfd notify={.fd=listener,.events=POLLIN};
        if (!stop && poll(&notify,1,1000)>0) {
            struct arrival event;
            int client=arrival_accept(listener,&event);
            if (client>=0) {
                int fd=arrival_open(&event);
                libusb_device_handle *h=NULL;
                if (fd>=0 && !libusb_wrap_sys_device(NULL,fd,&h)) session(h,fd,client,&event);
                else close(client);
                if (fd>=0) close(fd);
            }
        }
    }
    if (previous) libusb_unref_device(previous);
    libusb_exit(NULL); close(lock); return 0;
}
