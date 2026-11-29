import unittest
from arithmetic import twice


class ArithmeticTest(unittest.TestCase):
    def test_twice(self) -> None:
        self.assertEqual(twice(40), 42)
