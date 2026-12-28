"""Headless Blender 5.3 Skinned Mesh Decimator for CoD-AssetForge.

Imports a skinned glTF 2.0 .glb, applies COLLAPSE Decimate above the ARMATURE
modifier on each mesh object while preserving vertex-group skin weights, protects
hero material surfaces (eye, glow, mouth, visor, head), enforces Call of Duty's
max 4 bone influences per vertex with full normalization, and exports back to
glTF 2.0 .glb with skins, joints, weights, normals, UVs, and materials intact.

Usage:
  blender --background --factory-startup --python presets/blender/blender_decimate_skinned.py -- <in.glb> <out.glb> <target_verts>
"""
from __future__ import annotations

import sys
import bpy


HERO_MATERIAL_TOKENS = ("eye", "glow", "mouth", "visor", "head")
MIN_DECIMATE_VERTS = 180
MAX_COD_WEIGHTS_PER_VERTEX = 4


def _parse_args() -> tuple[str, str, int]:
    argv = sys.argv
    if "--" not in argv:
        raise SystemExit(
            "ERROR: Missing -- arguments: <in.glb> <out.glb> <target_verts>"
        )
    args = argv[argv.index("--") + 1:]
    if len(args) < 3:
        raise SystemExit(
            "ERROR: Expected 3 arguments: <in.glb> <out.glb> <target_verts>"
        )
    in_glb = args[0]
    out_glb = args[1]
    target_verts = max(300, int(args[2]))
    return in_glb, out_glb, target_verts


def _is_hero_surface(obj) -> bool:
    mat_names = " ".join(
        m.name.lower() for m in obj.data.materials if m is not None
    )
    return any(tok in mat_names for tok in HERO_MATERIAL_TOKENS)


def main() -> int:
    in_glb, out_glb, target_verts = _parse_args()

    bpy.ops.wm.read_factory_settings(use_empty=True)
    bpy.ops.import_scene.gltf(filepath=in_glb)

    mesh_objs = [o for o in bpy.context.scene.objects if o.type == "MESH"]
    if not mesh_objs:
        print(f"ERROR: No mesh objects imported from {in_glb}")
        return 1

    total_verts = sum(len(o.data.vertices) for o in mesh_objs)
    total_polys = sum(len(o.data.polygons) for o in mesh_objs)
    ratio = min(1.0, float(target_verts) / float(max(1, total_verts)))

    print(
        f"[af_blender_decimate] imported meshes={len(mesh_objs)} "
        f"verts={total_verts} polys={total_polys} target={target_verts} ratio={ratio:.4f}"
    )

    if ratio < 0.98:
        bpy.ops.object.select_all(action="DESELECT")
        for obj in mesh_objs:
            v_cnt = len(obj.data.vertices)
            # Keep tiny hero parts (eyes, glows, teeth, visors) intact.
            if v_cnt < MIN_DECIMATE_VERTS:
                continue

            if _is_hero_surface(obj):
                obj_ratio = max(0.35, min(1.0, ratio * 1.4))
            else:
                obj_ratio = max(0.05, ratio)

            bpy.context.view_layer.objects.active = obj
            obj.select_set(True)

            mod = obj.modifiers.new(name="AF_Decimate", type="DECIMATE")
            mod.decimate_type = "COLLAPSE"
            mod.ratio = obj_ratio
            mod.use_collapse_triangulate = True

            # Move DECIMATE above ARMATURE at index 0 so rest-pose skinning stays intact.
            while len(obj.modifiers) > 1 and obj.modifiers[0] != mod:
                bpy.ops.object.modifier_move_up(modifier=mod.name)

            bpy.ops.object.modifier_apply(modifier=mod.name)

            # Enforce T4/T5 max 4 bone influences per vertex and normalize to 1.0.
            if obj.vertex_groups:
                bpy.ops.object.mode_set(mode="WEIGHT_PAINT")
                bpy.ops.object.vertex_group_limit_total(
                    group_select_mode="ALL",
                    limit=MAX_COD_WEIGHTS_PER_VERTEX,
                )
                bpy.ops.object.vertex_group_normalize_all(
                    group_select_mode="ALL",
                    lock_active=False,
                )
                bpy.ops.object.mode_set(mode="OBJECT")

            obj.select_set(False)

    after_verts = sum(len(o.data.vertices) for o in mesh_objs)
    after_polys = sum(len(o.data.polygons) for o in mesh_objs)
    print(
        f"[af_blender_decimate] after decimate: verts={after_verts} polys={after_polys}"
    )

    bpy.ops.export_scene.gltf(
        filepath=out_glb,
        export_format="GLB",
        export_texcoords=True,
        export_normals=True,
        export_tangents=False,
        export_materials="EXPORT",
        export_skins=True,
        export_all_influences=False,
        export_def_bones=False,
        export_animations=False,
        export_yup=True,
    )
    print(f"[af_blender_decimate] exported -> {out_glb}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
