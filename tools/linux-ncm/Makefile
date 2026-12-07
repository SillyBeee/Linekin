CC ?= cc
PKG_CONFIG ?= pkg-config
CFLAGS ?= -O2 -g
WARN = -std=c11 -Wall -Wextra -Wpedantic
USB_CFLAGS = $(shell $(PKG_CONFIG) --cflags libusb-1.0)
USB_LIBS = $(shell $(PKG_CONFIG) --libs libusb-1.0)

.PHONY: all test clean
all: linekin-ncm
linekin-ncm: helper.c tap.c ncm.c ncm.h
	$(CC) $(CPPFLAGS) -D_GNU_SOURCE $(CFLAGS) $(WARN) $(USB_CFLAGS) $(LDFLAGS) -o $@ helper.c tap.c ncm.c $(USB_LIBS) $(LDLIBS)
protocol-test: protocol-test.c ncm.c ncm.h
	$(CC) $(CPPFLAGS) $(CFLAGS) $(WARN) $(LDFLAGS) -o $@ protocol-test.c ncm.c $(LDLIBS)
test: protocol-test
	./protocol-test
clean:
	$(RM) linekin-ncm protocol-test
