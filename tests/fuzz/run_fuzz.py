#!/usr/bin/env python3
"""
CLI & Native Zone Verifier Adversarial Fuzz Harness for CoD-AssetForge.

Exercises:
1. assetforge.exe with malformed arguments, missing files, corrupt files for every
   supported extension (.xmodel_bin, .semodel, .glb, .iwi, .gdt, .wav, .ff), and
   missing external tool env overrides (AF_BLENDER_EXE, AF_OAT_ROOT, etc.).
2. af_zone_verify.exe on 20 corrupt/truncated/bit-flipped FastFile (.ff) blobs,
   verifying non-zero exit code, valid JSON output with ok == false, and ZERO crashes
   (no Windows access violations 0xC0000005 / SEH exceptions).
"""

from __future__ import annotations

import argparse
import json
import os
import random
import struct
import subprocess
import sys
import time
import zlib
from pathlib import Path
from typing import Any


# Windows NTSTATUS / SEH crash exit codes (both unsigned 32-bit and signed 32-bit forms)
WINDOWS_CRASH_CODES = {
    0xC0000005,  # STATUS_ACCESS_VIOLATION
    0xC00000FD,  # STATUS_STACK_OVERFLOW
    0xC000001D,  # STATUS_ILLEGAL_INSTRUCTION
    0xC0000094,  # STATUS_INTEGER_DIVIDE_BY_ZERO
    0xC0000096,  # STATUS_PRIVILEGED_INSTRUCTION
    0xC0000374,  # STATUS_HEAP_CORRUPTION
    0xC0000409,  # STATUS_STACK_BUFFER_OVERRUN
    0xC0000417,  # STATUS_INVALID_CRUNTIME_PARAMETER
    0x80000003,  # STATUS_BREAKPOINT
}


def is_crash_exit_code(code: int) -> bool:
    if code < 0:
        # POSIX negative signal OR signed 32-bit NTSTATUS (e.g. -1073741819 == 0xC0000005)
        u32 = code & 0xFFFFFFFF
        if u32 in WINDOWS_CRASH_CODES or (0xC0000000 <= u32 <= 0xCFFFFFFF):
            return True
        return True
    if code in WINDOWS_CRASH_CODES:
        return True
    if 0xC0000000 <= code <= 0xCFFFFFFF:
        return True
    return False


def run_proc(
    cmd: list[str],
    env: dict[str, str] | None = None,
    timeout: float = 20.0,
) -> tuple[int, str, str, bool]:
    """Run a subprocess safely and return (returncode, stdout, stderr, timed_out)."""
    try:
        proc = subprocess.run(
            cmd,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=env,
            timeout=timeout,
            check=False,
        )
        stdout = proc.stdout.decode("utf-8", errors="replace")
        stderr = proc.stderr.decode("utf-8", errors="replace")
        return proc.returncode, stdout, stderr, False
    except subprocess.TimeoutExpired:
        return -999, "", "TIMEOUT", True


def make_synthetic_ff(version: int, body: bytes) -> bytes:
    header = b"IWffu100" + struct.pack("<I", version)
    return header + zlib.compress(body, level=6)


def generate_corrupt_ff_blobs(out_dir: Path) -> list[tuple[str, Path]]:
    """Create 20 distinct corrupt/truncated/bit-flipped .ff blobs for af_zone_verify."""
    rng = random.Random(0xAF_F022_2026)
    ff_dir = out_dir / "corrupt_ff"
    ff_dir.mkdir(parents=True, exist_ok=True)

    valid_xfile_t5 = struct.pack("<II7I", 16, 0, 0, 0, 0, 0, 16, 0, 0) + b"\x00" * 16
    valid_t5_blob = make_synthetic_ff(473, valid_xfile_t5)
    valid_t4_blob = make_synthetic_ff(387, valid_xfile_t5)

    def flip_bits(data: bytes, count: int) -> bytes:
        ba = bytearray(data)
        for _ in range(count):
            idx = rng.randrange(len(ba))
            ba[idx] ^= 1 << rng.randrange(8)
        return bytes(ba)

    # 20 distinct adversarial FastFile payloads
    specs: list[tuple[str, bytes]] = [
        ("ff_01_empty_0byte", b""),
        ("ff_02_short_4byte", b"IWff"),
        ("ff_03_bad_magic", b"BADMAGIC" + struct.pack("<I", 473) + b"\x78\x9c\x03\x00\x00\x00\x00\x01"),
        ("ff_04_unknown_version_999", b"IWffu100" + struct.pack("<I", 999) + zlib.compress(b"\x00" * 64)),
        ("ff_05_header_only_t5", b"IWffu100" + struct.pack("<I", 473)),
        ("ff_06_header_only_t4", b"IWffu100" + struct.pack("<I", 387)),
        ("ff_07_corrupt_zlib_t5", b"IWffu100" + struct.pack("<I", 473) + b"\x78\x9c\xff\xff\xff\xff\x00\x11"),
        ("ff_08_corrupt_zlib_t4", b"IWffu100" + struct.pack("<I", 387) + b"\xde\xad\xbe\xef" * 16),
        ("ff_09_truncated_zlib_t5", valid_t5_blob[: len(valid_t5_blob) // 2]),
        ("ff_10_truncated_zlib_t4", valid_t4_blob[: len(valid_t4_blob) // 2]),
        ("ff_11_tiny_decompressed_payload", make_synthetic_ff(473, b"\x01\x02\x03\x04")),
        ("ff_12_u32max_xfile_sizes_t5", make_synthetic_ff(473, struct.pack("<II7I", 0xFFFFFFFF, 0xFFFFFFFF, *([0xFFFFFFFF] * 7)) + b"\x00" * 64)),
        ("ff_13_u32max_xfile_sizes_t4", make_synthetic_ff(387, struct.pack("<II7I", 0xFFFFFFFF, 0xFFFFFFFF, *([0xFFFFFFFF] * 7)) + b"\x00" * 64)),
        ("ff_14_u32max_asset_count_t5", make_synthetic_ff(473, struct.pack("<II7I", 128, 0, 0, 0, 0, 0, 128, 0, 0) + struct.pack("<IIII", 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF) + b"\xFF" * 112)),
        ("ff_15_u32max_asset_count_t4", make_synthetic_ff(387, struct.pack("<II7I", 128, 0, 0, 0, 0, 0, 128, 0, 0) + struct.pack("<IIII", 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF) + b"\xFF" * 112)),
        ("ff_16_bitflip_t5_body", flip_bits(valid_t5_blob, 5)),
        ("ff_17_bitflip_t4_body", flip_bits(valid_t4_blob, 5)),
        ("ff_18_signed_magic_iwffs", b"IWffs100" + struct.pack("<I", 473) + rng.randbytes(128)),
        ("ff_19_random_noise_1kb", rng.randbytes(1024)),
        ("ff_20_non_utf8_xfile_t5", make_synthetic_ff(473, struct.pack("<II7I", 64, 0, 0, 0, 0, 0, 64, 0, 0) + bytes([0xFF, 0xFE, 0x80, 0x00] * 16))),
    ]

    result: list[tuple[str, Path]] = []
    for name, data in specs:
        p = ff_dir / f"{name}.ff"
        p.write_bytes(data)
        result.append((name, p))
    return result


def generate_corrupt_asset_files(out_dir: Path) -> list[tuple[str, str, Path]]:
    """Create corrupt files for every supported extension."""
    rng = random.Random(0xAF_5EED_0002)
    assets_dir = out_dir / "corrupt_assets"
    assets_dir.mkdir(parents=True, exist_ok=True)

    ext_payloads: dict[str, list[tuple[str, bytes]]] = {
        ".xmodel_bin": [
            ("empty", b""),
            ("lz4_bomb", b"*LZ4*" + struct.pack("<I", 0xFFFFFFFF) + b"\xF0\xFF\xFF"),
            ("noise", rng.randbytes(256)),
        ],
        ".semodel": [
            ("empty", b""),
            ("huge_counts", b"SEModel\x01\x00\x14\x00\x07\x03\x0F" + struct.pack("<III", 0x7FFFFFFF, 0x7FFFFFFF, 0x7FFFFFFF)),
            ("noise", rng.randbytes(128)),
        ],
        ".glb": [
            ("empty", b""),
            ("bad_chunk", b"glTF" + struct.pack("<IIII", 2, 0x7FFFFFFF, 0x7FFFFFFF, 0x4E4F534A) + b"{"),
            ("noise", rng.randbytes(256)),
        ],
        ".iwi": [
            ("empty", b""),
            ("bad_v6", b"IWi\x06\x0D\x00" + struct.pack("<HHHIIII", 65535, 65535, 1, 0xFFFFFFFF, 0, 0, 0)),
            ("bad_v13", b"IWi\x0D\x0E\x00" + struct.pack("<HHH", 0, 0, 0) + b"\xFF" * 36),
        ],
        ".gdt": [
            ("empty", b""),
            ("unclosed", b'{\n"bad" ( "material.gdf" ) {\n"colorMap" "unterminated'),
            ("non_utf8", b"\xFF\xFE\x80\xC0" * 32),
        ],
        ".wav": [
            ("empty", b""),
            ("huge_chunk", b"RIFF\xFF\xFF\xFF\xFFWAVEfmt \xFF\xFF\xFF\xFF\x01\x00\x00\x00"),
            ("noise", rng.randbytes(128)),
        ],
        ".ff": [
            ("empty", b""),
            ("corrupt_zlib", b"IWffu100" + struct.pack("<I", 473) + b"\x78\x9c\xff\xff\x00"),
            ("bad_magic", b"NOPE1234" + struct.pack("<I", 473) + b"\x00" * 32),
        ],
    }

    created: list[tuple[str, str, Path]] = []
    for ext, variants in ext_payloads.items():
        stem_ext = ext.lstrip(".")
        for variant_name, data in variants:
            p = assets_dir / f"corrupt_{stem_ext}_{variant_name}{ext}"
            p.write_bytes(data)
            created.append((ext, variant_name, p))
    return created


def record_case(
    results: list[dict[str, Any]],
    category: str,
    name: str,
    passed: bool,
    crashed: bool,
    returncode: int,
    detail: str,
) -> None:
    results.append(
        {
            "category": category,
            "name": name,
            "passed": passed,
            "crashed": crashed,
            "returncode": returncode,
            "detail": detail,
        }
    )


def main() -> int:
    parser = argparse.ArgumentParser(
        description="CoD-AssetForge CLI & native af_zone_verify adversarial fuzz harness"
    )
    parser.add_argument(
        "--assetforge",
        type=Path,
        default=Path("build/bin/assetforge.exe"),
        help="Path to assetforge.exe binary",
    )
    parser.add_argument(
        "--verify-exe",
        type=Path,
        default=Path("build/bin/af_zone_verify.exe"),
        help="Path to af_zone_verify.exe binary",
    )
    parser.add_argument(
        "--out-dir",
        type=Path,
        default=Path("build/fuzz"),
        help="Directory for fuzz fixtures and fuzz_report.json",
    )
    parser.add_argument(
        "--json",
        action="store_true",
        help="Print final JSON report to stdout",
    )
    args = parser.parse_args()

    t0 = time.perf_counter()
    af_exe = args.assetforge.resolve()
    verify_exe = args.verify_exe.resolve()
    out_dir = args.out_dir.resolve()
    out_dir.mkdir(parents=True, exist_ok=True)

    if not af_exe.is_file():
        print(f"ERROR: assetforge binary not found: {af_exe}", file=sys.stderr)
        return 2
    if not verify_exe.is_file():
        print(f"ERROR: af_zone_verify binary not found: {verify_exe}", file=sys.stderr)
        return 2

    results: list[dict[str, Any]] = []
    scratch_out = out_dir / "cli_out"
    scratch_out.mkdir(parents=True, exist_ok=True)

    # ------------------------------------------------------------------
    # 1. assetforge.exe malformed CLI arguments
    # ------------------------------------------------------------------
    malformed_arg_cases: list[tuple[str, list[str]]] = [
        ("unknown_subcommand", ["bogus-subcommand"]),
        ("missing_inspect_path", ["inspect"]),
        ("invalid_target_enum", ["port-model", "-i", "a.glb", "-o", str(scratch_out), "--target", "t99"]),
        ("invalid_max_bones_str", ["port-model", "-i", "a.glb", "-o", str(scratch_out), "--max-bones", "notanumber"]),
        ("invalid_iwi_format", ["convert-iwi", "-i", "a.png", "-o", "b.iwi", "--format", "bc99"]),
        ("invalid_budget_profile", ["audit-budget", "--profile", "bogus_profile"]),
        ("missing_verify_ff", ["verify-pack"]),
        ("missing_build_spec", ["build-pack"]),
        ("conflicting_inspect_args", ["inspect", "a.glb", "--input", "b.glb"]),
        ("invalid_threads_zero_str", ["--threads", "abc", "doctor"]),
    ]

    for name, cli_args in malformed_arg_cases:
        rc, stdout, stderr, timed_out = run_proc([str(af_exe), "--json"] + cli_args)
        crashed = timed_out or is_crash_exit_code(rc)
        passed = (not crashed) and (rc != 0)
        detail = f"rc={rc}, timed_out={timed_out}"
        if not passed:
            detail += f", stderr={stderr[:200]!r}"
        record_case(results, "cli_malformed_args", name, passed, crashed, rc, detail)

    # ------------------------------------------------------------------
    # 2. assetforge.exe missing input files across subcommands
    # ------------------------------------------------------------------
    missing_file = out_dir / "definitely_does_not_exist_12345.bin"
    missing_cases: list[tuple[str, list[str]]] = [
        ("inspect_missing", ["inspect", str(missing_file)]),
        ("port_model_missing", ["port-model", "-i", str(missing_file), "-o", str(scratch_out / "pm")]),
        ("port_anim_missing", ["port-anim", "-i", str(missing_file), "-o", str(scratch_out / "pa")]),
        ("bake_material_missing", ["bake-material", "-i", str(missing_file), "-o", str(scratch_out / "bm")]),
        ("convert_iwi_missing", ["convert-iwi", "-i", str(missing_file), "-o", str(scratch_out / "ci.iwi")]),
        ("port_weapon_missing", ["port-weapon", "-i", str(missing_file), "-o", str(scratch_out / "pw"), "--name", "m"]),
        ("port_enemy_missing", ["port-enemy", "-i", str(missing_file), "-o", str(scratch_out / "pe"), "--name", "e"]),
        ("port_audio_missing", ["port-audio", "-i", str(missing_file), "-o", str(scratch_out / "pau")]),
        ("build_pack_missing_spec", ["build-pack", "-s", str(missing_file), "-o", str(scratch_out / "bp")]),
        ("verify_pack_missing_ff", ["verify-pack", "--ff", str(missing_file)]),
    ]

    for name, cli_args in missing_cases:
        rc, stdout, stderr, timed_out = run_proc([str(af_exe), "--json"] + cli_args)
        crashed = timed_out or is_crash_exit_code(rc)
        passed = (not crashed) and (rc != 0)
        detail = f"rc={rc}, timed_out={timed_out}"
        if not passed:
            detail += f", stderr={stderr[:200]!r}"
        record_case(results, "cli_missing_files", name, passed, crashed, rc, detail)

    # ------------------------------------------------------------------
    # 3. assetforge.exe corrupt files for EVERY extension
    # ------------------------------------------------------------------
    corrupt_assets = generate_corrupt_asset_files(out_dir)
    for ext, variant, path in corrupt_assets:
        case_name = f"inspect_{ext.lstrip('.')}_{variant}"
        rc, stdout, stderr, timed_out = run_proc([str(af_exe), "--json", "inspect", str(path)])
        crashed = timed_out or is_crash_exit_code(rc)
        passed = (not crashed) and (rc != 0)
        detail = f"rc={rc}, ext={ext}, variant={variant}"
        if not passed:
            detail += f", stdout={stdout[:160]!r}, stderr={stderr[:160]!r}"
        record_case(results, "cli_corrupt_extensions", case_name, passed, crashed, rc, detail)

        # Also exercise format-specific subcommand where applicable
        if ext in (".xmodel_bin", ".semodel", ".glb"):
            pm_name = f"port_model_{ext.lstrip('.')}_{variant}"
            rc2, out2, err2, to2 = run_proc(
                [str(af_exe), "--json", "port-model", "-i", str(path), "-o", str(scratch_out / pm_name)]
            )
            crashed2 = to2 or is_crash_exit_code(rc2)
            passed2 = (not crashed2) and (rc2 != 0)
            record_case(
                results,
                "cli_corrupt_extensions",
                pm_name,
                passed2,
                crashed2,
                rc2,
                f"rc={rc2}, ext={ext}, variant={variant}",
            )
        elif ext == ".iwi":
            ci_name = f"convert_iwi_{variant}"
            rc2, out2, err2, to2 = run_proc(
                [str(af_exe), "--json", "convert-iwi", "-i", str(path), "-o", str(scratch_out / f"{ci_name}.png")]
            )
            crashed2 = to2 or is_crash_exit_code(rc2)
            passed2 = (not crashed2) and (rc2 != 0)
            record_case(
                results,
                "cli_corrupt_extensions",
                ci_name,
                passed2,
                crashed2,
                rc2,
                f"rc={rc2}, variant={variant}",
            )
        elif ext == ".ff":
            vp_name = f"verify_pack_{variant}"
            rc2, out2, err2, to2 = run_proc(
                [str(af_exe), "--json", "verify-pack", "--ff", str(path), "--zone-verify", str(verify_exe)]
            )
            crashed2 = to2 or is_crash_exit_code(rc2)
            passed2 = (not crashed2) and (rc2 != 0)
            record_case(
                results,
                "cli_corrupt_extensions",
                vp_name,
                passed2,
                crashed2,
                rc2,
                f"rc={rc2}, variant={variant}",
            )

    # ------------------------------------------------------------------
    # 4. Missing external tool env overrides (AF_BLENDER_EXE, AF_OAT_ROOT, etc.)
    # ------------------------------------------------------------------
    broken_env = os.environ.copy()
    broken_env["AF_BLENDER_EXE"] = "nonexistent_blender.exe"
    broken_env["AF_OAT_ROOT"] = "nonexistent_oat"
    broken_env["AF_FFMPEG_EXE"] = "nonexistent_ffmpeg.exe"
    broken_env["AF_FFPROBE_EXE"] = "nonexistent_ffprobe.exe"

    # 4a. doctor with broken env overrides should return valid JSON and zero crash
    rc, stdout, stderr, timed_out = run_proc([str(af_exe), "--json", "doctor"], env=broken_env)
    crashed = timed_out or is_crash_exit_code(rc)
    doc_json_ok = False
    try:
        doc = json.loads(stdout)
        doc_json_ok = isinstance(doc, dict) and "tools" in doc
    except Exception:
        doc_json_ok = False
    record_case(
        results,
        "cli_missing_tools_env",
        "doctor_with_nonexistent_tool_envs",
        (not crashed) and doc_json_ok,
        crashed,
        rc,
        f"rc={rc}, json_ok={doc_json_ok}",
    )

    # 4b. FBX import with AF_BLENDER_EXE=nonexistent_blender.exe -> clean error, no crash
    fake_fbx = out_dir / "fake_input.fbx"
    fake_fbx.write_bytes(b"Kaydara FBX Binary  \x00\x1a\x00")
    rc, stdout, stderr, timed_out = run_proc(
        [str(af_exe), "--json", "port-model", "-i", str(fake_fbx), "-o", str(scratch_out / "fbx_out")],
        env=broken_env,
    )
    crashed = timed_out or is_crash_exit_code(rc)
    record_case(
        results,
        "cli_missing_tools_env",
        "port_model_fbx_missing_blender_env",
        (not crashed) and (rc != 0),
        crashed,
        rc,
        f"rc={rc}, stderr={stderr[:160]!r}",
    )

    # 4c. build-pack with AF_OAT_ROOT=nonexistent_oat -> clean error, no crash
    minimal_spec = out_dir / "minimal_pack_spec.json"
    minimal_spec.write_text(
        json.dumps(
            {
                "mod_name": "fuzz_missing_oat",
                "target": "t5",
                "profile": "t5_linkermod_se",
                "zone_name": "fuzz_missing_oat",
                "xmodels": [],
                "materials": [],
                "images": [],
                "xanims": [],
                "weapons": [],
                "soundaliases": [],
                "rawfiles": [],
                "iwd_files": [],
            }
        ),
        encoding="utf-8",
    )
    rc, stdout, stderr, timed_out = run_proc(
        [
            str(af_exe),
            "--json",
            "build-pack",
            "-s",
            str(minimal_spec),
            "-o",
            str(scratch_out / "missing_oat_out"),
            "--linker",
            "nonexistent_oat/Linker.exe",
        ],
        env=broken_env,
    )
    crashed = timed_out or is_crash_exit_code(rc)
    record_case(
        results,
        "cli_missing_tools_env",
        "build_pack_missing_oat_linker",
        (not crashed) and (rc != 0),
        crashed,
        rc,
        f"rc={rc}, stderr={stderr[:160]!r}",
    )

    # ------------------------------------------------------------------
    # 5. af_zone_verify.exe on 20 corrupt/truncated/bit-flipped .ff blobs
    # ------------------------------------------------------------------
    corrupt_ffs = generate_corrupt_ff_blobs(out_dir)
    assert len(corrupt_ffs) == 20, f"expected 20 corrupt ff blobs, got {len(corrupt_ffs)}"

    for name, ff_path in corrupt_ffs:
        rc, stdout, stderr, timed_out = run_proc([str(verify_exe), str(ff_path), "--json"])
        crashed = timed_out or is_crash_exit_code(rc)
        json_valid = False
        ok_is_false = False
        parse_err = ""
        try:
            rep = json.loads(stdout)
            json_valid = isinstance(rep, dict) and ("ok" in rep) and ("errors" in rep)
            ok_is_false = rep.get("ok") is False
        except Exception as exc:
            parse_err = str(exc)

        passed = (not crashed) and (rc != 0) and json_valid and ok_is_false
        detail = f"rc={rc}, json_valid={json_valid}, ok_is_false={ok_is_false}"
        if parse_err:
            detail += f", json_err={parse_err}, stdout={stdout[:160]!r}"
        record_case(results, "zone_verify_corrupt_ff", name, passed, crashed, rc, detail)

    # Also test af_zone_verify.exe with missing file and invalid CLI option
    for name, zv_args in [
        ("missing_ff_file", [str(missing_file), "--json"]),
        ("unknown_flag", ["--bogus-flag"]),
        ("missing_iwd_value", [str(corrupt_ffs[0][1]), "--iwd"]),
    ]:
        rc, stdout, stderr, timed_out = run_proc([str(verify_exe)] + zv_args)
        crashed = timed_out or is_crash_exit_code(rc)
        json_valid = False
        ok_is_false = False
        try:
            rep = json.loads(stdout)
            json_valid = isinstance(rep, dict) and ("ok" in rep)
            ok_is_false = rep.get("ok") is False
        except Exception:
            pass
        passed = (not crashed) and (rc != 0) and json_valid and ok_is_false
        record_case(
            results,
            "zone_verify_cli_errors",
            name,
            passed,
            crashed,
            rc,
            f"rc={rc}, json_valid={json_valid}, ok_is_false={ok_is_false}",
        )

    elapsed_ms = round((time.perf_counter() - t0) * 1000.0, 2)
    total = len(results)
    passed_count = sum(1 for r in results if r["passed"])
    failed_count = total - passed_count
    crash_count = sum(1 for r in results if r["crashed"])

    by_category: dict[str, dict[str, int]] = {}
    for r in results:
        cat = by_category.setdefault(r["category"], {"total": 0, "passed": 0, "failed": 0, "crashes": 0})
        cat["total"] += 1
        if r["passed"]:
            cat["passed"] += 1
        else:
            cat["failed"] += 1
        if r["crashed"]:
            cat["crashes"] += 1

    report = {
        "ok": failed_count == 0 and crash_count == 0,
        "elapsed_ms": elapsed_ms,
        "summary": {
            "total": total,
            "passed": passed_count,
            "failed": failed_count,
            "crashes": crash_count,
        },
        "by_category": by_category,
        "failures": [r for r in results if not r["passed"]],
        "cases": results,
    }

    report_path = out_dir / "fuzz_report.json"
    report_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")

    if args.json:
        print(json.dumps(report, indent=2))
    else:
        print(
            f"CoD-AssetForge Fuzz Harness: {passed_count}/{total} passed, "
            f"{failed_count} failed, {crash_count} crashes ({elapsed_ms:.1f} ms)"
        )
        for cat, stats in by_category.items():
            print(
                f"  [{cat}] {stats['passed']}/{stats['total']} passed "
                f"(failed={stats['failed']}, crashes={stats['crashes']})"
            )
        if report["failures"]:
            print("FAILURES:")
            for f in report["failures"]:
                print(f"  - {f['category']}::{f['name']}: {f['detail']}")
        print(f"Report written to: {report_path}")

    return 0 if report["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())
