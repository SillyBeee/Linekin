#include "frame.h"
#include <assert.h>
#include <err.h>
#include <errno.h>
#include "host.h"
#include <poll.h>
#include <pthread.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/prctl.h>
#include <sys/random.h>
#include <sys/socket.h>
#include <sys/wait.h>
#include <unistd.h>

static int in, out, tap, tx[2], rx[2], is_host;

static void transfer(int send_data, uint8_t *b) {
  int n;
  if (is_host)
    n = host_transfer(send_data, b, BLOCK);
  else
    n = send_data ? write(out, b, BLOCK) : read(in, b, BLOCK);
  if (n != BLOCK)
    errx(1, "short USB block %d", n);
}
static void packet(int fd, int sending, uint8_t *b) {
  if ((sending ? write(fd, b, BLOCK) : read(fd, b, BLOCK)) != BLOCK)
    err(1, "queue");
}
static void *writer(void *unused) {
  (void)unused;
  uint8_t b[BLOCK];
  for (;;) {
    packet(tx[1], 0, b);
    transfer(1, b);
  }
  return NULL;
}
static void *reader(void *unused) {
  (void)unused;
  uint8_t b[BLOCK];
  for (;;) {
    transfer(0, b);
    if (!valid(b, BLOCK))
      errx(1, "invalid block");
    packet(rx[0], 1, b);
  }
  return NULL;
}
static void *deliver(void *unused) {
  (void)unused;
  uint8_t b[BLOCK];
  for (;;) {
    packet(rx[1], 0, b);
    for (unsigned i = HEADER; i < get16(b + 4);) {
      unsigned n = get16(b + i);
      i += 2;
      if (write(tap, b + i, n) != (ssize_t)n)
        err(1, "tap write");
      i += n;
    }
  }
  return NULL;
}
static void start(void *(*fn)(void *)) {
  pthread_t t;
  if (pthread_create(&t, NULL, fn, NULL))
    errx(1, "thread");
}
static void bridge(void) {
  if (socketpair(AF_UNIX, SOCK_SEQPACKET, 0, tx) ||
      socketpair(AF_UNIX, SOCK_SEQPACKET, 0, rx))
    err(1, "queues");
  start(writer);
  start(reader);
  start(deliver);
  for (;;) {
    uint8_t b[BLOCK], p[MAX_FRAME + 1];
    init_block(b);
    do {
      ssize_t n = read(tap, p, sizeof p);
      if (n < 0)
        err(1, "tap read");
      if (append(b, p, n))
        errx(1, "invalid Ethernet length");
      struct pollfd check = {tap, POLLIN, 0};
      if (poll(&check, 1, 0) <= 0)
        break;
    } while (get16(b + 4) + 2 + MAX_FRAME <= BLOCK);
    packet(tx[0], 1, b);
  }
}
static void random_block(uint8_t *b) {
  uint8_t p[MAX_FRAME];
  init_block(b);
  for (int i = 0; i < 2; i++) {
    if (getrandom(p, sizeof p, 0) != sizeof p || append(b, p, sizeof p))
      err(1, "random");
  }
}
static void verify(int first) {
  uint8_t b[BLOCK], echo[BLOCK];
  for (int i = 0; i < 256; i++) {
    for (int j = 0; j < 2; j++) {
      if (first == j) {
        random_block(b);
        transfer(1, b);
        transfer(0, echo);
        if (memcmp(b, echo, BLOCK))
          errx(1, "echo mismatch");
      } else {
        transfer(0, b);
        if (!valid(b, BLOCK))
          errx(1, "bad echo request");
        transfer(1, b);
      }
    }
  }
  puts("256 bidirectional random rounds passed");
}
int main(int argc, char **argv) {
  if (argc == 2 && !strcmp(argv[1], "test")) {
    uint8_t b[BLOCK];
    init_block(b);
    assert(!valid(b, BLOCK));
    random_block(b);
    assert(valid(b, BLOCK));
    assert(append(b, b, MAX_FRAME) < 0);
    for (unsigned i = 0; i < BLOCK; i++)
      assert(!valid(b, i));
    for (unsigned i = 0; i < HEADER; i++) {
      b[i] ^= 1;
      assert(!valid(b, BLOCK));
      b[i] ^= 1;
    }
    // Shortening the second frame must not accidentally expose valid records.
    memset(b + 12 + MAX_FRAME, 0xff, MAX_FRAME);
    for (unsigned n = 0; n <= 65535; n++) {
      put16(b + 10 + MAX_FRAME, n);
      assert(valid(b, BLOCK) == (n == MAX_FRAME));
    }
    int s[2];
    assert(!socketpair(AF_UNIX, SOCK_SEQPACKET, 0, s));
    int child = fork();
    assert(child >= 0);
    in = out = s[child == 0];
    close(s[child != 0]);
    verify(child == 0);
    if (child) {
      int status;
      assert(waitpid(child, &status, 0) == child && !status);
    }
    return 0;
  }
  // A killed supervisor must not leave a bridge holding the TAP open.
  pid_t parent = getppid();
  if (prctl(PR_SET_PDEATHSIG, SIGTERM) || parent == 1 || getppid() != parent)
    errx(1, "supervisor lost");
  if (argc != 6)
    errx(1, "host VID PID port tapfd | device inFD outFD - tapfd");
  is_host = !strcmp(argv[1], "host");
  if (is_host)
    host_open(strtoul(argv[2], NULL, 16), strtoul(argv[3], NULL, 16), argv[4]);
  else if (!strcmp(argv[1], "device")) {
    in = atoi(argv[2]);
    out = atoi(argv[3]);
  } else
    return 2;
  tap = atoi(argv[5]);
  verify(is_host || !strcmp(argv[4], "socket-host"));
  fflush(stdout);
  if (tap >= 0)
    bridge();
  return 0;
}
