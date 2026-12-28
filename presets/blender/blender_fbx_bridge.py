"""Headless Blender FBX-to-GLB bridge for CoD-AssetForge.

Usage:
    blender --background --factory-startup --python blender_fbx_bridge.py -- --input model.fbx --output model.glb
"""
from __future__ import annotations

import argparse
import os
import sys

import bpy


def parse_args(argv: list[str]) -> argparse.Namespace:
    if "--" in argv:
        user_args = argv[argv.index("--") + 1 :]
    else:
        user_args = []
    parser = argparse.ArgumentParser(description="Convert FBX to GLB via headless Blender.")
    parser.add_argument("--input", required=True, help="Input FBX file path")
    parser.add_argument("--output", required=True, help="Output GLB file path")
    parser.add_argument(
        "--global-scale",
        type=float,
        default=1.0,
        help="Optional FBX global scale multiplier (default: 1.0)",
    )
    return parser.parse_args(user_args)


def main() -> int:
    args = parse_args(sys.argv)
    in_path = os.path.abspath(args.input)
    out_path = os.path.abspath(args.output)

    if not os.path.isfile(in_path):
        print(f"ERROR: FBX input file not found: {in_path}", file=sys.stderr)
        return 2

    out_dir = os.path.dirname(out_path)
    if out_dir:
        os.makedirs(out_dir, exist_ok=True)

    # Reset to a clean empty scene before importing.
    bpy.ops.wm.read_factory_settings(use_empty=True)

    # Import FBX preserving armature hierarchy and skin weights.
    bpy.ops.import_scene.fbx(
        filepath=in_path,
        global_scale=args.global_scale,
        use_anim=False,
        automatic_bone_orientation=False,
        ignore_leaf_bones=False,
    )

    # Export to binary glTF 2.0 (.glb) in standard Y-up RHC space for af-formats::gltf_io.
    bpy.ops.export_scene.gltf(
        filepath=out_path,
        export_format="GLB",
        export_yup=True,
        export_skins=True,
        export_all_influences=False,
        export_apply=False,
        export_normals=True,
        export_texcoords=True,
        export_materials="EXPORT",
    )

    if not os.path.isfile(out_path):
        print(f"ERROR: GLB output was not created: {out_path}", file=sys.stderr)
        return 3

    return 0


if __name__ == "__main__":
    sys.exit(main())
