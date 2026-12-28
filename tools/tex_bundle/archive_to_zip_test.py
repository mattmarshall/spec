import io
from pathlib import Path
import tarfile
import tempfile
import unittest
import zipfile

from archive_to_zip import convert


class BundleConversionTest(unittest.TestCase):
    def make_tar(self, path, entries, timestamp=0):
        with tarfile.open(path, "w") as archive:
            for name, content in entries:
                entry = tarfile.TarInfo(name)
                entry.size = len(content)
                entry.mtime = timestamp
                archive.addfile(entry, io.BytesIO(content))

    def test_preserves_case_distinct_names_and_every_byte_deterministically(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            entries = [("SHA256SUM", b"0" * 64), ("cherokee.tfm", b"lower"),
                       ("Cherokee.tfm", b"upper"), ("large.bin", b"0123456789" * 200000)]
            for iteration in (1, 2):
                source = root / f"source-{iteration}.tar"
                self.make_tar(source, entries, timestamp=iteration * 100000)
                self.assertEqual(convert(source, root / f"bundle-{iteration}.zip"), len(entries))
            first = root / "bundle-1.zip"
            self.assertEqual(first.read_bytes(), (root / "bundle-2.zip").read_bytes())
            with zipfile.ZipFile(first) as archive:
                self.assertEqual(archive.namelist(), [name for name, _ in entries])
                for name, expected in entries:
                    self.assertEqual(archive.read(name), expected)

    def test_invalid_bundles_do_not_replace_existing_output(self):
        cases = [
            [("no-fingerprint.tex", b"text")],
            [("SHA256SUM", b"0" * 64), ("../escape", b"bad")],
            [("SHA256SUM", b"0" * 64), ("/absolute", b"bad")],
            [("SHA256SUM", b"0" * 64), ("nested/file", b"bad")],
            [("SHA256SUM", b"0" * 64), ("same", b"one"), ("same", b"two")],
        ]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for entries in cases:
                with self.subTest(entries=entries):
                    source, output = root / "source.tar", root / "output.zip"
                    self.make_tar(source, entries)
                    output.write_bytes(b"preserve-existing")
                    with self.assertRaises(ValueError):
                        convert(source, output)
                    self.assertEqual(output.read_bytes(), b"preserve-existing")
                    self.assertEqual(list(root.glob("*.tmp")), [])

    def test_links_are_not_followed(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source, output = root / "source.tar", root / "output.zip"
            with tarfile.open(source, "w") as archive:
                entry = tarfile.TarInfo("external")
                entry.type = tarfile.SYMTYPE
                entry.linkname = "/etc/passwd"
                archive.addfile(entry)
            with self.assertRaises(ValueError):
                convert(source, output)
            self.assertFalse(output.exists())


if __name__ == "__main__":
    unittest.main()
