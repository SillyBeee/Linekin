#include "host.h"
#include <err.h>
#include <libusb.h>
#include <stdio.h>
#include <string.h>

static libusb_device_handle *usb;
static int in, out;
void host_open(unsigned vid, unsigned pid, const char *port) {
  libusb_device **devices;
  if (libusb_init(NULL))
    errx(1, "libusb init");
  ssize_t count = libusb_get_device_list(NULL, &devices);
  for (ssize_t i = 0; i < count; i++) {
    libusb_device *d = devices[i];
    struct libusb_device_descriptor desc;
    if (libusb_get_device_descriptor(d, &desc) || desc.idVendor != vid ||
        desc.idProduct != pid)
      continue;
    uint8_t path[8];
    int depth = libusb_get_port_numbers(d, path, sizeof path);
    if (depth <= 0)
      continue;
    char name[64];
    int k = snprintf(name, sizeof name, "%u", libusb_get_bus_number(d));
    for (int j = 0; j < depth; j++)
      k += snprintf(name + k, sizeof name - k, "%c%u", j ? '.' : '-', path[j]);
    if (strcmp(name, port))
      continue;
    struct libusb_config_descriptor *c;
    if (libusb_get_active_config_descriptor(d, &c) || c->bNumInterfaces != 1 ||
        c->interface->num_altsetting != 1)
      errx(1, "configuration");
    const struct libusb_interface_descriptor *a = c->interface->altsetting;
    if (a->bInterfaceClass != 255 || a->bInterfaceSubClass != 0x4c ||
        a->bInterfaceProtocol != 1 || a->bNumEndpoints != 2 ||
        a->bAlternateSetting || !a->iInterface)
      errx(1, "protocol");
    for (int j = 0; j < 2; j++) {
      const struct libusb_endpoint_descriptor *e = a->endpoint + j;
      if (e->bmAttributes != 2 || !(e->bEndpointAddress & 15))
        errx(1, "endpoint");
      if (e->bEndpointAddress & 128)
        in = e->bEndpointAddress;
      else
        out = e->bEndpointAddress;
    }
    unsigned char label[64];
    if (!in || !out || libusb_open(d, &usb) ||
        libusb_get_string_descriptor_ascii(usb, a->iInterface, label,
                                           sizeof label) != 14 ||
        memcmp(label, "Linekin Bulk 1", 14) ||
        libusb_claim_interface(usb, a->bInterfaceNumber))
      errx(1, "interface unavailable");
    libusb_free_config_descriptor(c);
    libusb_free_device_list(devices, 1);
    return;
  }
  errx(1, "no matching device at selected port");
}

int host_transfer(int send_data, uint8_t *buffer, int length) {
  int n;
  int r = libusb_bulk_transfer(usb, send_data ? out : in, buffer, length, &n,
                               send_data ? 5000 : 0);
  if (r)
    errx(1, "%s", libusb_error_name(r));
  return n;
}
