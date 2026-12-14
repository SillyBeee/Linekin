CFLAGS += -std=gnu11 -Wall -Wextra -Werror -O2 -pthread $(shell pkg-config --cflags libusb-1.0)
LDLIBS += $(shell pkg-config --libs libusb-1.0)
bridge: bridge.c frame.h host.c host.h
	$(CC) $(CFLAGS) bridge.c host.c $(LDLIBS) -o $@
test: bridge
	./bridge test
	python3 -B -m unittest test_run
clean:
	rm -f bridge
.PHONY: test clean
