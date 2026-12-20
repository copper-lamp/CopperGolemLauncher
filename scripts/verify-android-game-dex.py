"""Verify that Release DEX defines every class protected by the game keep rules."""

import argparse
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import zipfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("apk", "rules", "dexdump"):
        parser.add_argument(name, type=Path)
    args = parser.parse_args()
    expected = set()
    for line in args.rules.read_text(encoding="utf-8").splitlines():
        match = re.fullmatch(r"-keep class (\S+) \{ \*; \}", line)
        if not match:
            raise SystemExit(f"Unrecognized game keep rule: {line!r}")
        expected.add("L" + match[1].replace(".", "/") + ";")
    if not expected:
        raise SystemExit("The Release game keep list is empty")

    missing = expected.copy()
    with zipfile.ZipFile(args.apk) as apk, tempfile.TemporaryDirectory() as tmp:
        entries = [name for name in apk.namelist() if re.fullmatch(r"classes[0-9]*\.dex", name)]
        if not entries:
            raise SystemExit("APK contains no DEX files")
        dex = Path(tmp) / "classes.dex"
        for entry in entries:
            with apk.open(entry) as src, dex.open("wb") as dst:
                shutil.copyfileobj(src, dst)
            with subprocess.Popen([args.dexdump, dex], stdout=subprocess.PIPE) as proc:
                for line in proc.stdout:
                    match = re.fullmatch(rb"\s*Class descriptor\s*:\s*'([^']+)'\s*", line)
                    if match:
                        missing.discard(match[1].decode("utf-8", errors="replace"))
                if proc.wait():
                    raise SystemExit(f"dexdump failed for {entry}: {proc.returncode}")

    if missing:
        examples = "\n".join(sorted(missing)[:30])
        raise SystemExit(f"Release APK is missing {len(missing)} game classes:\n{examples}")
    print(f"Verified {len(expected)} retained game classes across {len(entries)} DEX files")


if __name__ == "__main__":
    main()
