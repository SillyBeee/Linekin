#pragma once
#include <stdint.h>
#include <string.h>
enum { BLOCK = 4096, MAX_FRAME = 1514, HEADER = 8 };
static unsigned get16(const uint8_t *p) { return p[0] + 256u * p[1]; }
static void put16(uint8_t *p, unsigned n) {
  p[0] = n;
  p[1] = n >> 8;
}
static void init_block(uint8_t *b) {
  memset(b, 0, BLOCK);
  memcpy(b, "LK\1\0", 4);
  put16(b + 4, HEADER);
}
static int append(uint8_t *b, const uint8_t *p, size_t n) {
  unsigned end = get16(b + 4);
  if (n < 14 || n > MAX_FRAME || end + 2 + n > BLOCK)
    return -1;
  put16(b + end, n);
  memcpy(b + end + 2, p, n);
  put16(b + 4, end + 2 + n);
  return 0;
}
// Validate the entire batch before delivering even its first frame.
static int valid(const uint8_t *b, size_t size) {
  if (size != BLOCK || memcmp(b, "LK\1\0", 4) || get16(b + 6))
    return 0;
  unsigned end = get16(b + 4), i = HEADER;
  if (end > BLOCK || end <= HEADER)
    return 0;
  while (i < end) {
    if (end - i < 2)
      return 0;
    unsigned n = get16(b + i);
    i += 2;
    if (n < 14 || n > MAX_FRAME || n > end - i)
      return 0;
    i += n;
  }
  for (; i < BLOCK; i++)
    if (b[i])
      return 0;
  return 1;
}
