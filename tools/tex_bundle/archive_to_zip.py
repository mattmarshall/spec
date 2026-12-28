"""Convert the pinned, flat Tectonic tar snapshot to a deterministic local ZIP."""

import argparse
import os
from pathlib import Path
import shutil
import tarfile
import tempfile
import zipfile


def convert(archive: Path, output: Path) -> int:
    """Preserve all file bytes and case-sensitive names without disk extraction."""
    output.parent.mkdir(parents=True, exist_ok=True)
    handle = tempfile.NamedTemporaryFile(dir=output.parent, suffix=".zip.tmp", delete=False)
    temporary = Path(handle.name)
    handle.close()
    seen = set()
    try:
        with tarfile.open(archive, mode="r|") as source, zipfile.ZipFile(temporary, "w") as target:
            for member in source:
                name = member.name
                if not member.isfile() or name in ("", ".", "..") or "/" in name or "\\" in name:
                    raise ValueError(f"expected a flat regular bundle file: {name!r}")
                if name in seen:
                    raise ValueError(f"duplicate bundle filename: {name!r}")
                seen.add(name)
                info = zipfile.ZipInfo(name, date_time=(1980, 1, 1, 0, 0, 0))
                info.create_system = 3
                info.external_attr = 0o100644 << 16
                # Stored entries avoid platform zlib differences and preserve
                # reproducible bytes across the pinned Python platforms.
                info.compress_type = zipfile.ZIP_STORED
                with source.extractfile(member) as reader, target.open(info, "w", force_zip64=True) as writer:
                    shutil.copyfileobj(reader, writer, length=1024 * 1024)
            if "SHA256SUM" not in seen:
                raise ValueError("bundle has no SHA256SUM fingerprint")
        os.replace(temporary, output)
    finally:
        temporary.unlink(missing_ok=True)
    return len(seen)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--archive", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    try:
        count = convert(args.archive, args.output)
    except (OSError, ValueError, tarfile.TarError) as error:
        parser.error(str(error))
    print(f"Packed all {count} TeX bundle files into {args.output}")


if __name__ == "__main__":
    main()
