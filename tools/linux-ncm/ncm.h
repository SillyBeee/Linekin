#ifndef LINEKIN_NCM_H
#define LINEKIN_NCM_H
#include <stdint.h>
#include <stddef.h>
#define FRAME_MAX 1514u
struct limits { unsigned rx, tx, divisor, remainder, align; };
static inline unsigned le16(const uint8_t *p) { return p[0] | ((unsigned)p[1] << 8); }
static inline uint32_t le32(const uint8_t *p) { return le16(p) | ((uint32_t)le16(p+2) << 16); }
static inline void put16(uint8_t *p, unsigned v) { p[0]=v; p[1]=v>>8; }
static inline void put32(uint8_t *p, uint32_t v) { put16(p,v); put16(p+2,v>>16); }
struct function { int data, mac, caps; };
int ncm_function(const uint8_t *, size_t, unsigned, struct function *);
int ncm_limits(const uint8_t *, size_t, struct limits *);
typedef int (*control_cb)(void *,unsigned,unsigned,unsigned,uint8_t *,unsigned);
int ncm_negotiate(control_cb,void *,unsigned,struct limits *);
int ncm_encode(uint8_t *, size_t, const struct limits *, unsigned, const uint8_t *, size_t);
typedef void (*frame_cb)(void *,const uint8_t *,size_t);
int ncm_decode(const uint8_t *, size_t, frame_cb, void *);
#endif
