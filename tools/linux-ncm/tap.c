#include <errno.h>
#include <fcntl.h>
#include <linux/if.h>
#include <linux/if_tun.h>
#include <linux/rtnetlink.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/socket.h>
#include <unistd.h>

/* One acknowledged RTM_NEWLINK sets identity before bringing the link up. */
static void attr(struct nlmsghdr *h,int type,const void *data,int size)
{
    struct rtattr *a=(void *)((char *)h+NLMSG_ALIGN(h->nlmsg_len));
    a->rta_type=type; a->rta_len=RTA_LENGTH(size);
    memcpy(RTA_DATA(a),data,size);
    h->nlmsg_len=NLMSG_ALIGN(h->nlmsg_len)+RTA_ALIGN(a->rta_len);
}
static int configure(int index,const unsigned char mac[6])
{
    static const char alias[]="linekin:cdc-ncm:05ac:1905";
    struct { struct nlmsghdr h; struct ifinfomsg i; char attrs[128]; } msg={0};
    struct sockaddr_nl kernel={.nl_family=AF_NETLINK};
    msg.h.nlmsg_len=NLMSG_LENGTH(sizeof(msg.i)); msg.h.nlmsg_type=RTM_NEWLINK;
    msg.h.nlmsg_flags=NLM_F_REQUEST|NLM_F_ACK; msg.h.nlmsg_seq=1;
    msg.i.ifi_index=index; msg.i.ifi_flags=IFF_UP; msg.i.ifi_change=IFF_UP;
    attr(&msg.h,IFLA_ADDRESS,mac,6); attr(&msg.h,IFLA_IFALIAS,alias,sizeof(alias));
    int sock=socket(AF_NETLINK,SOCK_RAW|SOCK_CLOEXEC,NETLINK_ROUTE);
    if (sock<0) return -1;
    int ok=-1;
    if (sendto(sock,&msg,msg.h.nlmsg_len,0,(void *)&kernel,sizeof(kernel))>=0) {
        struct { struct nlmsghdr h; struct nlmsgerr e; } ack;
        ssize_t n=recv(sock,&ack,sizeof(ack),0);
        if (n>=(ssize_t)sizeof(ack) && ack.h.nlmsg_type==NLMSG_ERROR && ack.h.nlmsg_seq==1) {
            errno=-ack.e.error; ok=ack.e.error ? -1 : 0;
        }
    }
    close(sock); return ok;
}
int tap_open(unsigned ctrl,const unsigned char mac[6])
{
    struct ifreq ifr={0};
    snprintf(ifr.ifr_name,sizeof(ifr.ifr_name),"lk-ncm%u",ctrl);
    ifr.ifr_flags=(short)(IFF_TAP|IFF_NO_PI|IFF_TUN_EXCL);
    int fd=open("/dev/net/tun",O_RDWR|O_NONBLOCK|O_CLOEXEC);
    if (fd<0) return -1;
    if (ioctl(fd,TUNSETIFF,&ifr)<0) goto fail;
    int sock=socket(AF_INET,SOCK_DGRAM|SOCK_CLOEXEC,0);
    if (sock<0) goto fail;
    int rc=ioctl(sock,SIOCGIFINDEX,&ifr); close(sock);
    if (rc<0 || configure(ifr.ifr_ifindex,mac)<0) goto fail;
    return fd;
fail:
    close(fd); return -1;
}
