import struct
import unittest
from types import SimpleNamespace
from linekin_ffs import descriptors
from run import main


class Supervisor(unittest.TestCase):
    def test_descriptor_layout(self):
        descriptors_blob, strings = descriptors()
        self.assertEqual(struct.unpack_from("<5I", descriptors_blob), (3, 66, 3, 3, 3))
        self.assertEqual(len(descriptors_blob), 66)
        for offset, packet in ((20, 64), (43, 512)):
            self.assertEqual(
                descriptors_blob[offset : offset + 9],
                bytes([9, 4, 0, 0, 2, 255, 76, 1, 1]),
            )
            for i, address in enumerate((129, 2)):
                self.assertEqual(
                    struct.unpack_from("<BBBBHB", descriptors_blob, offset + 9 + i * 7),
                    (7, 5, address, 2, packet, 0),
                )
        self.assertEqual(
            struct.unpack_from("<IIIIH", strings), (2, len(strings), 1, 1, 0x409)
        )
        self.assertEqual(strings[18:], b"Linekin Bulk 1\0")

    def test_reject_before_access(self):
        for role, ids, port in (
            ("host", "05ac:1905", "1-1"),
            ("host", "0000:0000", "1-1"),
            ("device", "1234:1234", "../busy"),
            ("host", "1234:1234", "*"),
        ):
            with self.assertRaises(ValueError):
                main(SimpleNamespace(role=role, id=ids, port=port))
