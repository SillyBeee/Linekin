#pragma once
#include <stdint.h>

void host_open(unsigned vid, unsigned pid, const char *port);
int host_transfer(int send_data, uint8_t *buffer, int length);
