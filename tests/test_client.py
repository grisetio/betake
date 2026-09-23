from __future__ import annotations

import tempfile
import unittest
from pathlib import Path

from live_web.client import _credential


class CredentialFileTests(unittest.TestCase):
    def test_symlinked_credential_file_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            target = root / "credential-target"
            target.write_text("secret\n", encoding="utf-8")
            target.chmod(0o600)
            credential_path = root / "credential"
            credential_path.symlink_to(target)

            with self.assertRaises(RuntimeError):
                _credential(credential_path)

            self.assertTrue(credential_path.is_symlink())
            self.assertEqual("secret\n", target.read_text(encoding="utf-8"))


if __name__ == "__main__":
    unittest.main()
