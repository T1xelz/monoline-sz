import unittest

from szdeob.runtime.process import PAGE, MemError, Process


class FakeProcess(Process):
    """Process over a bytes image; page 2 is unreadable. Counts direct reads."""

    def __init__(self):
        self._pages = None
        self.image = bytes(range(256)) * (4 * PAGE // 256)
        self.direct = 0

    def _read_direct(self, addr, size):
        self.direct += 1
        if addr < 2 * PAGE + PAGE and addr + size > 2 * PAGE:
            raise MemError(addr, size, 299)
        return self.image[addr:addr + size]


class SnapshotTests(unittest.TestCase):
    def test_reads_match_direct_and_hit_the_cache(self):
        p = FakeProcess()
        with p.snapshot():
            self.assertEqual(p.read(10, 4), p.image[10:14])
            self.assertEqual(p.read(20, 8), p.image[20:28])
        self.assertEqual(p.direct, 1)

    def test_read_across_a_page_boundary(self):
        p = FakeProcess()
        with p.snapshot():
            self.assertEqual(p.read(PAGE - 3, 8), p.image[PAGE - 3:PAGE + 5])

    def test_unreadable_page_raises_like_a_direct_read(self):
        p = FakeProcess()
        with p.snapshot():
            with self.assertRaises(MemError):
                p.read(2 * PAGE + 8, 4)
            with self.assertRaises(MemError):
                p.read(2 * PAGE - 2, 4)

    def test_large_reads_and_reads_outside_a_snapshot_go_direct(self):
        p = FakeProcess()
        p.read(0, 4)
        with p.snapshot():
            p.read(0, PAGE)
        self.assertEqual(p.direct, 2)
        self.assertIsNone(p._pages)


if __name__ == "__main__":
    unittest.main()
