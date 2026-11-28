import unittest

from szdeob.stages.s06_verify import procyon_sample


class ProcyonSampleTests(unittest.TestCase):
    def test_takes_largest_classes_without_suffix(self):
        classes = {"a.class": b"x" * 5, "b.class": b"x" * 9, "c.class": b"x" * 7}
        self.assertEqual(procyon_sample(classes, 2), ["b", "c"])

    def test_equal_sizes_are_ordered_by_name(self):
        classes = {"z.class": b"xx", "m.class": b"xx", "k.class": b"x"}
        self.assertEqual(procyon_sample(classes, 3), ["m", "z", "k"])

    def test_small_jar_returns_all_classes(self):
        self.assertEqual(procyon_sample({"only.class": b"x"}, 3), ["only"])


if __name__ == "__main__":
    unittest.main()
