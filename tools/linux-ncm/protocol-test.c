#include "ncm.h"
#include <assert.h>
#include <stdio.h>
#include <string.h>

struct fake { int calls,extended,fail; };
static int control(void *ctx,unsigned dir,unsigned req,unsigned value,uint8_t *p,unsigned n)
{
    struct fake *dev=ctx;
    const unsigned order[]={0x80,0x84,0x8a,0x86,0x88};
    assert(dev->calls<5 && req==order[dev->calls++]);
    assert(dir==(req==0x80?0xa1:0x21) && value==0);
    if (dev->fail==dev->calls) return n ? (int)n-1 : -1;
    if (req==0x80) {
        assert(n==28); put16(p,28); put16(p+2,3); put32(p+4,65536);
        put32(p+16,16384); put16(p+20,8); put16(p+22,3); put16(p+24,16);
    } else if (req==0x86) {
        assert(n==(dev->extended?8u:4u) && le32(p)==32768);
    } else if (req==0x88) { assert(n==2 && le16(p)==FRAME_MAX); }
    else assert(!n);
    return n;
}
static void count(void *arg,const uint8_t *p,size_t n)
{
    assert(n==60 && *p==0x55); ++*(int *)arg;
}
int main(void)
{
    uint8_t descriptors[]={5,0x24,6,2,7,13,0x24,15,5,0,0,0,0,0x8e,0x3e,0,0,0,6,0x24,26,0,1,0xbb};
    struct function f;
    assert(!ncm_function(descriptors,sizeof(descriptors),2,&f));
    assert(f.data==7 && f.mac==5 && f.caps==0xbb);
    assert(ncm_function(descriptors,sizeof(descriptors)-1,2,&f)<0);
    assert(ncm_function(descriptors,sizeof(descriptors),0,&f)<0);
    struct limits l;
    for (int extended=0;extended<=1;extended++) {
        for (int fail=0;fail<=5;fail++) {
            struct fake dev={.extended=extended,.fail=fail};
            int rc=ncm_negotiate(control,&dev,extended?0xbb:0x1b,&l);
            assert(fail ? rc<0 : (rc==0 && dev.calls==5));
        }
    }
    struct fake dev={0}; assert(!ncm_negotiate(control,&dev,0x1b,&l));
    uint8_t block[2048]={0},frame[60]; memset(frame,0x55,sizeof(frame));
    int n=ncm_encode(block,sizeof(block),&l,0xffff,frame,sizeof(frame));
    assert(n>0 && le16(block+6)==65535);
    unsigned ndp=le16(block+10),off=le16(block+ndp+8);
    assert(ndp%16==0 && (off+14)%8==3);
    int frames=0;
    assert(ncm_decode(block,n,count,&frames)==1 && frames==1);
    /* Independent chained NDP with a second Ethernet frame. */
    put16(block+ndp+6,128); memcpy(block+128,"NCM0",4); put16(block+132,16);
    put16(block+136,150); put16(block+138,60); memcpy(block+150,frame,60); put16(block+8,210);
    assert(ncm_decode(block,210,count,&frames)==2 && frames==3);
    put16(block+134,ndp); assert(ncm_decode(block,210,count,&frames)<0 && frames==3);
    put16(block+134,0); put16(block+136,off); assert(ncm_decode(block,210,count,&frames)<0 && frames==3);
    put16(block+136,150); assert(ncm_decode(block,209,count,&frames)<0 && frames==3);
    put16(block+140,2000); assert(ncm_decode(block,210,count,&frames)<0 && frames==3);
    puts("OK: Union mapping, class negotiation + failure injection, NTB16 alignment, chained RX and malformed blocks");
}
