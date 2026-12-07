#include "ncm.h"
#include <string.h>

int ncm_function(const uint8_t *p, size_t n, unsigned ctrl, struct function *f)
{
    *f=(struct function){-1,-1,-1};
    while (n) {
        if (n<2 || p[0]<2 || p[0]>n) return -1;
        if (p[1]==0x24 && p[0]>=3) {
            switch (p[2]) {
            case 6: /* CDC Union, exactly one subordinate interface */
                if (p[0]!=5 || p[3]!=ctrl || f->data!=-1) return -1;
                f->data=p[4]; break;
            case 15: /* Ethernet Networking */
                if (p[0]<13 || le16(p+8)<FRAME_MAX) return -1;
                f->mac=p[3]; break;
            case 26: /* NCM */
                if (p[0]<6) return -1;
                f->caps=p[5]; break;
            }
        }
        unsigned len=p[0]; p+=len; n-=len;
    }
    return f->data>=0 && (unsigned)f->data!=ctrl && f->mac>0 && f->caps>=0 ? 0 : -1;
}

static unsigned minimum(unsigned a,unsigned b) { return a<b?a:b; }
static int power2(unsigned x) { return x && !(x&(x-1)); }
int ncm_limits(const uint8_t *p,size_t n,struct limits *l)
{
    if (n<28 || le16(p)<28 || le16(p)>n || !(le16(p+2)&1)) return -1;
    l->rx=minimum(le32(p+4),32768); l->tx=minimum(le32(p+16),32768);
    l->divisor=le16(p+20); l->remainder=le16(p+22); l->align=le16(p+24);
    return l->rx>=2048 && l->tx>=2048 && power2(l->divisor) &&
        l->remainder<l->divisor && power2(l->align) && l->align>=4 ? 0 : -1;
}

int ncm_negotiate(control_cb ctl, void *ctx, unsigned caps, struct limits *l)
{
    uint8_t p[28]={0};
    int n=ctl(ctx,0xa1,0x80,0,p,sizeof(p)); /* GET_NTB_PARAMETERS */
    if (n<0 || ncm_limits(p,(size_t)n,l)) return -1;
    if ((le16(p+2)&2) && ctl(ctx,0x21,0x84,0,NULL,0)!=0) return -1; /* NTB16 */
    if ((caps&16) && ctl(ctx,0x21,0x8a,0,NULL,0)!=0) return -1; /* no CRC */
    memset(p,0,8); put32(p,l->rx);
    unsigned size=(caps&32)?8:4;
    if (ctl(ctx,0x21,0x86,0,p,size)!=(int)size) return -1;
    if (caps&8) {
        put16(p,FRAME_MAX);
        if (ctl(ctx,0x21,0x88,0,p,2)!=2) return -1;
    }
    return 0;
}

int ncm_encode(uint8_t *p,size_t cap,const struct limits *l,unsigned seq,
               const uint8_t *frame,size_t len)
{
    unsigned ndp=(12+l->align-1)&~(l->align-1);
    unsigned base=ndp+16;
    /* The payload alignment applies to the bytes following the Ethernet header. */
    unsigned off=base+((l->remainder-base-14)&(l->divisor-1));
    size_t total=off+len;
    if (len<14 || len>FRAME_MAX || total>cap || total>l->tx) return -1;
    memset(p,0,off); memcpy(p,"NCMH",4); put16(p+4,12); put16(p+6,seq);
    put16(p+8,total); put16(p+10,ndp); memcpy(p+ndp,"NCM0",4);
    put16(p+ndp+4,16); put16(p+ndp+8,off); put16(p+ndp+10,len);
    memcpy(p+off,frame,len); return (int)total;
}

/* Mark occupied bytes. Overlaps also catch NDP loops and duplicate entries. */
static int reserve(uint8_t *bits,unsigned start,unsigned len,unsigned end)
{
    if (start>end || len>end-start) return -1;
    for (unsigned i=start;i<start+len;i++) {
        unsigned bit=1u<<(i%8);
        if (bits[i/8]&bit) return -1;
        bits[i/8]|=bit;
    }
    return 0;
}
int ncm_decode(const uint8_t *p,size_t size,frame_cb cb,void *arg)
{
    uint8_t used[4096]={0};
    if (size<12 || size>sizeof(used)*8 || memcmp(p,"NCMH",4) || le16(p+4)!=12) return -1;
    unsigned end=le16(p+8),first=le16(p+10);
    if (!end) end=(unsigned)size; /* USB short packet terminates this NTB */
    if (end>size || !first || reserve(used,0,12,end)) return -1;
    int frames=0;
    for (unsigned pos=first;pos;pos=le16(p+pos+6)) {
        if (pos>end || end-pos<16 || pos%4 || memcmp(p+pos,"NCM0",4)) return -1;
        unsigned len=le16(p+pos+4);
        if (len<16 || len%4 || reserve(used,pos,len,end)) return -1;
        int terminated=0;
        for (unsigned i=pos+8;i<pos+len;i+=4) {
            unsigned off=le16(p+i), n=le16(p+i+2);
            if (!off && !n) { terminated=1; continue; }
            if (terminated || n<14 || n>FRAME_MAX || reserve(used,off,n,end)) return -1;
            frames++;
        }
        if (!terminated) return -1;
    }
    /* Deliver only after validating the entire block. */
    for (unsigned pos=first;pos;pos=le16(p+pos+6)) {
        for (unsigned i=pos+8;le16(p+i);i+=4) cb(arg,p+le16(p+i),le16(p+i+2));
    }
    return frames;
}
