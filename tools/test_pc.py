"""Path guard of tools/pc.py: everything that reaches the PC (fetch --remove, stop, launch
--replace, push, run) goes through pc_path(). Run: python3 -m unittest tools/test_pc.py"""
import importlib.util
import os
import unittest

# Fixed fake values: the test never reads the developer's .pc.env (setdefault in pc.py keeps these).
os.environ["WNL_PC_ROOT"] = r"C:\Users\dev\Projects\wnl-dev"
os.environ["WNL_PEER"] = "test-peer"
_spec = importlib.util.spec_from_file_location("pc", os.path.join(os.path.dirname(__file__), "pc.py"))
pc = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(pc)
ROOT = pc.PC_ROOT.rstrip("\\")


class PcPathGuard(unittest.TestCase):
    def test_paths_that_resolve_outside_or_onto_the_root_are_refused(self):
        for rel in [".", "x\\..", "x\\..\\..\\y", ROOT + "\\..", ROOT, "shima\\..\\..\\Documents",
                    "shima/../..", "shima\\.. ", "shima\\x.", "shima\\a:stream", "C:\\Windows\\x"]:
            with self.assertRaises(SystemExit, msg=rel):
                pc.pc_path(rel)

    def test_paths_inside_are_normalized_case_insensitively(self):
        self.assertEqual(pc.pc_path("shima\\.\\sub\\..\\shima.exe"), ROOT + "\\shima\\shima.exe")
        self.assertEqual(pc.pc_path(ROOT.upper() + "\\shima\\x"), ROOT.upper() + "\\shima\\x")

    def test_remove_needs_app_and_folder(self):
        self.assertFalse(pc.removable(pc.pc_path("shima")))
        self.assertFalse(pc.removable(pc.pc_path("shima\\sub\\..")))
        self.assertTrue(pc.removable(pc.pc_path("shima\\selftest-1")))


if __name__ == "__main__":
    unittest.main()
