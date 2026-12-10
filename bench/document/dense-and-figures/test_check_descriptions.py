import contextlib
import io
import os
from pathlib import Path
import runpy
import sys
import tempfile
import unittest
from unittest import mock


class KeyFileTests(unittest.TestCase):
    def test_explicit_and_environment_key_files_keep_authorization_off_redirects(self):
        script = Path(__file__).with_name("check_descriptions.py")
        with tempfile.TemporaryDirectory() as directory:
            key = Path(directory) / "test.key"
            key.write_text("fixture", encoding="utf-8")
            for args, env in [(["--key-file", str(key)], {}), ([], {"COGITATOR_KEY_FILE": str(key)})]:
                with self.subTest(args=args), mock.patch.dict(os.environ, env), mock.patch.object(sys, "argv", [str(script), *args]), mock.patch("urllib.request.urlopen", return_value=io.StringIO('{"regions":[]}')) as urlopen, contextlib.redirect_stdout(io.StringIO()):
                    runpy.run_path(str(script), run_name="__main__")
                request = urlopen.call_args.args[0]
                self.assertNotIn("Authorization", request.headers)
                self.assertEqual(request.get_header("Authorization"), "Bearer fixture")


if __name__ == "__main__":
    unittest.main()
