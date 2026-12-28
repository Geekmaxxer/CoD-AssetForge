#!/usr/bin/env python3
"""Host verification test suite for native/af_zone_verify (af_zone_verify.exe).

100% portable: takes --exe, --t4-ff, --t5-ff, --t5-zombie-ff (or env vars
AF_TEST_T4_FF, AF_TEST_T5_FF, AF_TEST_T5_ZOMBIE_FF). Retail FastFile checks
skip cleanly when no retail .ff path is supplied on another machine.
"""

from __future__ import annotations

import argparse
import json
import os
import struct
import subprocess
import sys
import tempfile
import zlib
from pathlib import Path


def run_verifier(exe: Path, ff_path: Path, extra_args: list[str] | None = None) -> tuple[int, dict]:
    cmd = [str(exe), str(ff_path), "--json"]
    if extra_args:
        cmd.extend(extra_args)
    proc = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", errors="replace")
    try:
        payload = json.loads(proc.stdout)
    except json.JSONDecodeError as exc:
        raise AssertionError(
            f"Verifier stdout was not valid JSON (rc={proc.returncode}): {exc}\n"
            f"STDOUT:\n{proc.stdout[:1000]}\nSTDERR:\n{proc.stderr[:1000]}"
        ) from exc
    return proc.returncode, payload


def test_corrupt_and_missing_ff(exe: Path) -> None:
    with tempfile.TemporaryDirectory(prefix="af_zv_test_") as tmp:
        tmp_dir = Path(tmp)

        # 1. Corrupt random bytes
        corrupt_ff = tmp_dir / "corrupt_zone.ff"
        corrupt_ff.write_bytes(b"NOT_A_FASTFILE_1234567890" * 4)
        rc, data = run_verifier(exe, corrupt_ff)
        assert rc != 0, f"Expected non-zero exit code for corrupt .ff, got {rc}"
        assert data.get("ok") is False, f"Expected ok=false for corrupt .ff, got {data}"
        assert len(data.get("errors", [])) >= 1, "Expected at least one error for corrupt .ff"

        # 2. Truncated T5 header (valid magic IWffu100, truncated zlib body)
        trunc_ff = tmp_dir / "truncated_t5.ff"
        trunc_ff.write_bytes(b"IWffu100\xd9\x01\x00\x00\x78\x9c\x01\x02")
        rc, data = run_verifier(exe, trunc_ff)
        assert rc == 1, f"Expected exit code 1 for truncated .ff, got {rc}"
        assert data.get("ok") is False, f"Expected ok=false for truncated .ff, got {data}"
        codes = {e.get("code") for e in data.get("errors", [])}
        assert "CORRUPT_ZLIB_STREAM" in codes, f"Expected CORRUPT_ZLIB_STREAM in {codes}"

        # 2b. Header-only T5 / T4 (12 bytes, no zlib stream)
        for label, ver in (("t4", 387), ("t5", 473)):
            hdr_only = tmp_dir / f"header_only_{label}.ff"
            hdr_only.write_bytes(b"IWffu100" + struct.pack("<I", ver))
            rc, data = run_verifier(exe, hdr_only)
            assert rc == 1 and data.get("ok") is False
            codes = {e.get("code") for e in data.get("errors", [])}
            assert "INVALID_FASTFILE_HEADER" in codes, f"Expected INVALID_FASTFILE_HEADER in {codes}"

        # 2c. Valid zlib stream with tiny decompressed payload (< 36-byte XFile header)
        tiny_dec = tmp_dir / "tiny_dec_t5.ff"
        tiny_dec.write_bytes(b"IWffu100" + struct.pack("<I", 473) + zlib.compress(b"\x00\x00\x00\x00"))
        rc, data = run_verifier(exe, tiny_dec)
        assert rc == 1 and data.get("ok") is False
        codes = {e.get("code") for e in data.get("errors", [])}
        assert "INVALID_XFILE_HEADER" in codes, f"Expected INVALID_XFILE_HEADER in {codes}"

        # 2d. Crafted hostile XAssetList (u32max asset count) must be caught cleanly by SEH guard
        xfile_hdr = struct.pack("<9I", 128, 0, 0, 0, 0, 0, 128, 0, 0)
        hostile_body = xfile_hdr + (b"\xff" * 128)
        hostile_ff = tmp_dir / "hostile_u32max_assets_t5.ff"
        hostile_ff.write_bytes(b"IWffu100" + struct.pack("<I", 473) + zlib.compress(hostile_body))
        rc, data = run_verifier(exe, hostile_ff)
        assert rc == 1 and data.get("ok") is False, f"Expected clean rc=1 ok=false for hostile .ff, got rc={rc} data={data}"
        codes = {e.get("code") for e in data.get("errors", [])}
        assert "ZONE_LOAD_SEH_CRASH" in codes or "ZONE_LOAD_FAILED" in codes, f"Unexpected codes {codes}"

        # 3. Missing file
        missing_ff = tmp_dir / "does_not_exist.ff"
        rc, data = run_verifier(exe, missing_ff)
        assert rc != 0, f"Expected non-zero exit code for missing .ff, got {rc}"
        assert data.get("ok") is False, f"Expected ok=false for missing .ff, got {data}"

        # 4. Help flag exits 0
        help_proc = subprocess.run([str(exe), "--help"], capture_output=True, text=True)
        assert help_proc.returncode == 0, f"Expected --help exit 0, got {help_proc.returncode}"

    print("[PASS] corrupt / truncated / missing .ff and --help tests")


def test_iwi_negative_checks(exe: Path, ff_path: Path, expected_game: str) -> None:
    rc, base = run_verifier(exe, ff_path)
    assert rc == 0 and base.get("ok") is True
    disk_images = [
        img
        for img in base.get("images", [])
        if img.get("category") == 3 and img.get("name") and not img["name"].startswith(("$", "*"))
    ]
    if not disk_images:
        return
    sample_img = disk_images[0]
    img_name = sample_img["name"]

    with tempfile.TemporaryDirectory(prefix="af_zv_iwi_") as tmp:
        img_dir = Path(tmp) / "images"
        img_dir.mkdir(parents=True, exist_ok=True)
        bad_iwi = img_dir / f"{img_name}.iwi"

        # Bad magic check
        bad_iwi.write_bytes(b"BAD!" + b"\x00" * 60)
        rc_bad, data_bad = run_verifier(exe, ff_path, ["--images-dir", tmp])
        assert rc_bad != 0 and data_bad.get("ok") is False
        codes = {e.get("code") for e in data_bad.get("errors", [])}
        assert "IWI_BAD_MAGIC" in codes, f"Expected IWI_BAD_MAGIC in {codes}"

        # Wrong IWI version check (v13 for T4 or v6 for T5)
        wrong_ver = 13 if expected_game == "T4" else 6
        bad_iwi.write_bytes(b"IWi" + bytes([wrong_ver]) + b"\x0b\x00" + b"\x04\x00\x04\x00\x01\x00" + b"\x00" * 52)
        rc_ver, data_ver = run_verifier(exe, ff_path, ["--images-dir", tmp])
        assert rc_ver != 0 and data_ver.get("ok") is False
        codes_ver = {e.get("code") for e in data_ver.get("errors", [])}
        assert "IWI_WRONG_VERSION" in codes_ver, f"Expected IWI_WRONG_VERSION in {codes_ver}"
        assert "IWI_PICMIP0_SIZE_MISMATCH" in codes_ver, f"Expected IWI_PICMIP0_SIZE_MISMATCH in {codes_ver}"

    print(f"[PASS] IWI negative checks ({expected_game}, sample={img_name})")


def test_retail_t4(exe: Path, t4_ff: Path) -> None:
    rc, data = run_verifier(exe, t4_ff)
    assert rc == 0, f"Expected exit code 0 for T4 stock .ff {t4_ff}, got {rc}; errors={data.get('errors', [])[:5]}"
    assert data.get("ok") is True, f"Expected ok=true for T4 stock .ff, errors={data.get('errors', [])[:5]}"
    assert data.get("game") == "T4", f"Expected game='T4', got {data.get('game')!r}"
    counts = data.get("asset_counts", {})
    assert counts.get("total_non_ref", 0) > 0, f"Expected non-zero assets in T4 zone, counts={counts}"
    print(
        f"[PASS] retail T4 ({t4_ff.name}): non_ref={counts.get('total_non_ref')} "
        f"xmodels={counts.get('xmodels')} images={counts.get('images')} materials={counts.get('materials')}"
    )


def test_retail_t5(exe: Path, t5_ff: Path, require_xmodels: bool = False) -> None:
    rc, data = run_verifier(exe, t5_ff)
    assert rc == 0, f"Expected exit code 0 for T5 stock .ff {t5_ff}, got {rc}; errors={data.get('errors', [])[:5]}"
    assert data.get("ok") is True, f"Expected ok=true for T5 stock .ff, errors={data.get('errors', [])[:5]}"
    assert data.get("game") == "T5", f"Expected game='T5', got {data.get('game')!r}"
    counts = data.get("asset_counts", {})
    assert counts.get("total_non_ref", 0) > 0, f"Expected non-zero assets in T5 zone, counts={counts}"

    xmodels = data.get("xmodels", [])
    if require_xmodels:
        assert len(xmodels) > 0, f"Expected XModels in {t5_ff.name}"
    for m in xmodels:
        if m.get("num_surfs", 0) > 0:
            assert m.get("has_highmip_bounds") is True, (
                f"Expected non-NULL highMipBounds on stock T5 XModel {m.get('name')}"
            )
            assert m.get("num_bones", 0) <= 128, f"Stock T5 XModel {m.get('name')} exceeded 128 bones"

    print(
        f"[PASS] retail T5 ({t5_ff.name}): non_ref={counts.get('total_non_ref')} "
        f"xmodels={counts.get('xmodels')} xanims={counts.get('xanims')} "
        f"images={counts.get('images')} materials={counts.get('materials')} weapons={counts.get('weapons')}"
    )


def main() -> int:
    parser = argparse.ArgumentParser(description="Run af_zone_verify host tests")
    parser.add_argument("--exe", required=True, type=Path, help="Path to af_zone_verify.exe")
    parser.add_argument("--t4-ff", type=Path, default=None, help="Optional retail T4 FastFile (e.g. code_post_gfx.ff)")
    parser.add_argument("--t5-ff", type=Path, default=None, help="Optional retail T5 FastFile (e.g. code_post_gfx.ff)")
    parser.add_argument(
        "--t5-zombie-ff",
        type=Path,
        default=None,
        help="Optional retail T5 FastFile with XModels (e.g. common_zombie.ff)",
    )
    args = parser.parse_args()

    exe: Path = args.exe.resolve()
    if not exe.is_file():
        print(f"[FAIL] af_zone_verify executable not found: {exe}", file=sys.stderr)
        return 1

    test_corrupt_and_missing_ff(exe)

    t4_ff = args.t4_ff or (Path(os.environ["AF_TEST_T4_FF"]) if os.environ.get("AF_TEST_T4_FF") else None)
    if t4_ff and t4_ff.is_file():
        test_retail_t4(exe, t4_ff)
        test_iwi_negative_checks(exe, t4_ff, "T4")
    else:
        print("[SKIP] retail T4 .ff check (no --t4-ff or AF_TEST_T4_FF provided)")

    t5_ff = args.t5_ff or (Path(os.environ["AF_TEST_T5_FF"]) if os.environ.get("AF_TEST_T5_FF") else None)
    if t5_ff and t5_ff.is_file():
        test_retail_t5(exe, t5_ff, require_xmodels=False)
        test_iwi_negative_checks(exe, t5_ff, "T5")
    else:
        print("[SKIP] retail T5 .ff check (no --t5-ff or AF_TEST_T5_FF provided)")

    t5_zm = args.t5_zombie_ff or (
        Path(os.environ["AF_TEST_T5_ZOMBIE_FF"]) if os.environ.get("AF_TEST_T5_ZOMBIE_FF") else None
    )
    if t5_zm and t5_zm.is_file():
        test_retail_t5(exe, t5_zm, require_xmodels=True)
    else:
        print("[SKIP] retail T5 zombie .ff check (no --t5-zombie-ff or AF_TEST_T5_ZOMBIE_FF provided)")

    print("[OK] All executed af_zone_verify tests passed.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
