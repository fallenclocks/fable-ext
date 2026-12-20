"""Offline tests for the Blender CI installer."""

import hashlib
import http.client
import io
import os
import sys
import tarfile
import tempfile
import unittest
import zipfile
from pathlib import Path
from unittest.mock import patch

import fetch_blender as fetch


def archive(suffix):
    buffer = io.BytesIO()
    folder = f"blender-4.5.10-{suffix.split('.')[0]}"
    if suffix.endswith(".zip"):
        with zipfile.ZipFile(buffer, "w") as z:
            z.writestr(f"{folder}/blender.exe", b"good")
    else:
        with tarfile.open(fileobj=buffer, mode="w:xz") as t:
            info = tarfile.TarInfo(f"{folder}/blender")
            info.size = 4
            t.addfile(info, io.BytesIO(b"good"))
    return buffer.getvalue()


class FetchTests(unittest.TestCase):
    def setUp(self):
        self.dest = Path(
            self.enterContext(tempfile.TemporaryDirectory(prefix="with spaces "))
        )
        self.output = self.dest / "output"
        self.enterContext(patch.dict(os.environ, GITHUB_OUTPUT=str(self.output)))
        self.http = self.enterContext(
            patch.object(
                fetch, "urlopen", side_effect=AssertionError("unexpected request")
            )
        )
        self.enterContext(patch.object(sys, "platform", "linux"))

    def cli(self, *args):
        with (
            patch.object(sys, "argv", ["fetch", *args]),
            patch("sys.stdout", new_callable=io.StringIO) as stdout,
            patch("sys.stderr", new_callable=io.StringIO) as stderr,
        ):
            status = fetch.main()
            return status, stdout.getvalue().strip(), stderr.getvalue()

    def test_matrix_outputs(self):
        releases = fetch.pins()
        self.assertEqual(len(releases), 2)
        for series in releases:
            number = releases[series]["patch"]
            for platform, suffix in zip(("linux", "win32"), fetch.SUFFIXES):
                with patch.object(sys, "platform", platform):
                    name = f"blender-{series}.{number}-{suffix}"
                    self.assertEqual(
                        self.cli(series, "--pinned", "--name-only"), (0, name, "")
                    )
                    self.assertEqual(
                        self.output.read_text(),
                        f"file={name}\nsha256={releases[series][suffix]}\n",
                    )
                    self.output.unlink()
        self.http.assert_not_called()

    def test_install(self):
        for platform, suffix in zip(("linux", "win32"), fetch.SUFFIXES):
            data = archive(suffix)
            record = {"patch": 10, suffix: hashlib.sha256(data).hexdigest()}
            name = f"blender-4.5.10-{suffix}"
            args = ("4.5", "--pinned", "--dest", str(self.dest))
            with (
                patch.object(sys, "platform", platform),
                patch.object(fetch, "pins", return_value={"4.5": record}),
            ):
                self.http.reset_mock()
                self.http.side_effect = [io.BytesIO(data)]
                (self.dest / (name + ".part")).write_bytes(b"junk")
                first = Path(self.cli(*args)[1])
                self.assertEqual(first.read_bytes(), b"good")
                self.assertIn(
                    f"exe={first.as_posix()}\nfile={name}\n", self.output.read_text()
                )
                first.write_bytes(b"stale")
                second = Path(self.cli(*args)[1])
                self.assertEqual(second.read_bytes(), b"good")
                (self.dest / name).write_bytes(b"corrupt")
                with self.assertRaisesRegex(SystemExit, "SHA-256 mismatch"):
                    self.cli(*args)
                self.http.assert_called_once_with(
                    f"{fetch.BASE}/Blender4.5/{name}", timeout=600
                )

    def test_failed_download_never_published(self):
        self.http.side_effect = [io.BytesIO(b"broken"), io.BytesIO(b"short")]
        args = (next(iter(fetch.pins())), "--pinned", "--dest", str(self.dest))
        with self.assertRaisesRegex(SystemExit, "SHA-256 mismatch"):
            self.cli(*args)
        with (
            patch.object(fetch.shutil, "copyfileobj", side_effect=ConnectionError),
            self.assertRaises(ConnectionError),
        ):
            self.cli(*args)
        self.assertEqual(list(self.dest.iterdir()), [])

    def test_invalid_input(self):
        for args in [
            ("../4.5",),
            ("4.5", "--name", "../blender-4.5.18-linux-x64.tar.xz"),
            ("4.5", "--name", "blender-5.3.1-linux-x64.tar.xz"),
            ("9.9", "--pinned"),
            ("4.5", "--pinned", "--name", "override"),
        ]:
            with self.assertRaises(SystemExit):
                self.cli(*args)
        for field, value in [("patch", "../"), (fetch.SUFFIXES[0], "bad")]:
            releases = fetch.pins()
            next(iter(releases.values()))[field] = value
            with (
                patch("tomllib.load", return_value=releases),
                self.assertRaisesRegex(SystemExit, "invalid Blender pin"),
            ):
                self.cli("4.5", "--pinned")
        self.http.assert_not_called()

    @patch.dict(sys.modules, tomllib=None)
    def test_standalone(self):
        with self.assertRaisesRegex(SystemExit, "tomllib"):
            self.cli("4.5", "--pinned", "--name-only")
        name = "blender-4.5.10-linux-x64.tar.xz"
        listing = f'href="{name}" href="{name.replace(".10-", ".9-")}"'
        self.http.side_effect = [
            io.BytesIO(listing.encode()),
            io.BytesIO(archive(fetch.SUFFIXES[0])),
        ]
        self.assertEqual(self.cli("4.5", "--name-only"), (0, name, ""))
        exe = self.cli("4.5", "--name", name, "--dest", str(self.dest))[1]
        self.assertEqual(Path(exe).read_bytes(), b"good")
        self.assertEqual(self.http.call_count, 2)

    def test_freshness(self):
        with patch.object(fetch, "pins", return_value={"4.5": {"patch": 10}}):
            for versions, code in [((10, 10), 0), ((11, 11), 1), ((11, 10), 2)]:
                listing = "".join(
                    f'href="blender-4.5.{n}-{suffix}"'
                    for n, suffix in zip(versions, fetch.SUFFIXES)
                )
                self.http.side_effect = [io.BytesIO(listing.encode())]
                status, _, error = self.cli("--check-latest")
                self.assertEqual(status, code)
                self.assertEqual("Partial release" in error, versions[0] != versions[1])
            self.http.side_effect = TimeoutError
            self.assertEqual(self.cli("--check-latest")[0], 2)

    def test_incomplete_series_takes_precedence(self):
        releases = {"4.5": {"patch": 10}, "5.3": {"patch": 1}}
        incomplete = b'href="blender-4.5.10-linux-x64.tar.xz"'
        update = b'href="blender-5.3.2-linux-x64.tar.xz" href="blender-5.3.2-windows-x64.zip"'
        with patch.object(fetch, "pins", return_value=releases):
            self.http.side_effect = [io.BytesIO(incomplete), io.BytesIO(update)]
            status, output, error = self.cli("--check-latest")
            self.assertEqual(status, 2)
            self.assertIn("no Blender 4.5 build for windows-x64.zip", error)
            self.assertIn("5.3.2", output)
            self.http.side_effect = [
                http.client.IncompleteRead(b"partial"),
                io.BytesIO(update),
            ]
            status, output, error = self.cli("--check-latest")
            self.assertEqual(status, 2)
            self.assertIn("IncompleteRead", error)
            self.assertIn("5.3.2", output)
