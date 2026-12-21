# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (c) 2026 FableExt contributors
"""What the add-on's buttons do, as plain functions (the operators in __init__.py only call these).

Everything that understands meshes lives in the fablex CLI. These functions drive Blender (export
glTF, import glTF, edit weights) and pass files to the CLI.
"""

from __future__ import annotations

import json
import os
import re
import tempfile
from pathlib import Path

import bpy

from . import cli

#: Custom property holding the findings of the last check on an object (JSON list).
FINDINGS_PROP = "fablex_findings"

#: glTF exporter settings the CLI expects (see the glTF conventions page). Options a Blender
#: version does not have are left out.
EXPORT_SETTINGS = {
    "export_format": "GLB",
    "export_yup": True,
    "export_apply": False,  # modifiers other than Armature would drop shape keys
    "export_texcoords": True,
    "export_normals": True,
    "export_tangents": True,
    "export_materials": "EXPORT",
    "export_image_format": "NONE",
    "export_vertex_color": "NONE",
    "export_skins": True,
    "export_all_influences": True,  # keep every influence, so the CLI can check the limit
    "export_def_bones": True,  # deform bones only: control bones are not part of the mesh
    "export_rest_position_armature": True,
    "export_morph": True,
    "export_morph_normal": True,
    "export_morph_tangent": False,
    "export_try_sparse_sk": False,
    "export_animations": False,
    "export_cameras": False,
    "export_lights": False,
    "export_extras": False,
}


def exporter_settings(**overrides) -> dict:
    """EXPORT_SETTINGS plus overrides, without options this Blender's exporter lacks."""
    props = bpy.ops.export_scene.gltf.get_rna_type().properties
    wanted = {**EXPORT_SETTINGS, **overrides}
    out = {}
    for key, value in wanted.items():
        prop = props.get(key)
        if prop is None:
            continue
        if prop.type == "ENUM" and value not in {i.identifier for i in prop.enum_items}:
            continue
        out[key] = value
    return out


def addon_prefs(context):
    addon = context.preferences.addons.get(__package__)
    return addon.preferences if addon else None


def fablex_exe(context) -> str:
    prefs = addon_prefs(context)
    exe = cli.find_fablex(prefs.fablex_path if prefs else "")
    cli.check_version(exe)
    return exe


def work_dir(context) -> Path:
    s = context.scene.fablex
    if s.work_dir:
        d = Path(bpy.path.abspath(s.work_dir))
    elif bpy.data.filepath:
        d = Path(bpy.data.filepath).parent / "fablex_export"
    else:
        d = Path(tempfile.gettempdir()) / "fablex_export"
    d.mkdir(parents=True, exist_ok=True)
    return d


def mesh_name(context) -> str:
    s = context.scene.fablex
    return s.mesh_name or context.scene.name or "mesh"


def objects_in_scope(context) -> list:
    scope = context.scene.fablex.scope
    if scope == "SELECTED":
        objs = list(context.selected_objects)
    elif scope == "COLLECTION":
        objs = list(context.view_layer.active_layer_collection.collection.all_objects)
    else:
        objs = list(context.scene.objects)
    return [o for o in objs if o.type in {"MESH", "ARMATURE"}]


#: Cached `fablex mesh layouts --json` entries so Blender UI redraws stay instant.
_CACHED_LAYOUTS: list[dict] | None = None


def cached_layout_items() -> list[tuple[str, str, str]]:
    """Returns cached EnumProperty layout items (or fallback items before refresh)."""
    return cli.layout_enum_items(_CACHED_LAYOUTS)


def refresh_layouts(context) -> list[dict]:
    """Queries `fablex mesh layouts --json` and updates the cached dropdown list."""
    global _CACHED_LAYOUTS  # noqa: PLW0603
    exe = fablex_exe(context)
    found = cli.layouts(exe)
    _CACHED_LAYOUTS = found if isinstance(found, list) else []
    return _CACHED_LAYOUTS


def sidecar_data(context, materials: dict[str, str] | None = None) -> dict:
    s = context.scene.fablex
    return {
        "target": s.target_path.replace("\\", "/"),
        "family": s.family.strip(),
        "fits": cli.parse_fits(getattr(s, "fits", "")),
        "slot": getattr(s, "slot", "").strip(),
        "skeleton": bpy.path.abspath(s.skeleton_path) if s.skeleton_path else "",
        "reference": bpy.path.abspath(s.reference_path) if s.reference_path else "",
        "max_influences": s.max_influences,
        "materials": materials if materials is not None else material_map(context),
        "morphs": morph_map(context),
    }


def channel_name(namespace: str, key_name: str) -> str:
    """`Big Belly` in namespace `my_mod` -> `my_mod:big_belly` (a morph channel ID)."""
    name = re.sub(r"[^a-z0-9_.-]+", "_", key_name.strip().lower()).strip("_")
    return f"{namespace}:{name}"


def morph_map(context) -> dict[str, str]:
    """Shape key name -> morph channel, for plain names when a channel namespace is set.

    Shape keys already named `<mod_id>:<name>` need no entry. The first key (the basis) is not a
    morph target and is skipped.
    """
    namespace = context.scene.fablex.morph_namespace.strip()
    if not namespace:
        return {}
    out = {}
    for obj in objects_in_scope(context):
        keys = getattr(getattr(obj, "data", None), "shape_keys", None)
        if obj.type != "MESH" or keys is None:
            continue
        for kb in keys.key_blocks[1:]:
            if ":" not in kb.name:
                out[kb.name] = channel_name(namespace, kb.name)
    return out


def scope_materials(context) -> list:
    """Unique Blender materials assigned to meshes in the active export scope, in scene order."""
    seen: set[str] = set()
    out: list = []
    for obj in objects_in_scope(context):
        for slot in getattr(obj, "material_slots", []):
            mat = slot.material
            if mat is not None and mat.name not in seen:
                seen.add(mat.name)
                out.append(mat)
    return out


def material_game_path(mat) -> str:
    """Reads a material's game material path from the RNA property or custom property."""
    rna_val = getattr(mat, "fablex_material", "")
    if isinstance(rna_val, str) and rna_val.strip():
        return rna_val.strip()
    custom = mat.get("fablex_material") if hasattr(mat, "get") else None
    return str(custom).strip() if custom else ""


def material_map(context) -> dict[str, str]:
    """Material name -> game material path, from each material's `fablex_material` property."""
    out = {}
    for mat in scope_materials(context):
        game_path = material_game_path(mat)
        if game_path:
            out[mat.name] = game_path
    return out


def export_gltf(context) -> tuple[Path, Path]:
    """Exports the objects in scope to `<work dir>/<name>.glb` and writes its sidecar."""
    out_dir = work_dir(context)
    name = mesh_name(context)
    glb = out_dir / f"{name}.glb"
    objs = objects_in_scope(context)
    if not any(o.type == "MESH" for o in objs):
        raise cli.CliError("There is no mesh to export. Check the export scope.")
    scope = context.scene.fablex.scope
    context.view_layer.update()
    previous = [o for o in context.view_layer.objects if o.select_get()]
    active = context.view_layer.objects.active
    try:
        if scope != "SCENE":
            for o in context.view_layer.objects:
                o.select_set(o in objs)
        if context.mode != "OBJECT":
            bpy.ops.object.mode_set(mode="OBJECT")
        bpy.ops.export_scene.gltf(
            filepath=str(glb),
            use_selection=scope != "SCENE",
            **exporter_settings(),
        )
    finally:
        if scope != "SCENE":
            for o in context.view_layer.objects:
                o.select_set(o in previous)
            context.view_layer.objects.active = active
    sidecar = out_dir / f"{name}.fablex.json"
    cli.write_sidecar(str(sidecar), sidecar_data(context))
    return glb, sidecar


def _mod_dir(context) -> str | None:
    s = context.scene.fablex
    return bpy.path.abspath(s.mod_dir) if s.mod_dir else None


def clear_findings(context) -> None:
    for obj in context.scene.objects:
        if FINDINGS_PROP in obj:
            del obj[FINDINGS_PROP]
    context.scene.fablex.findings.clear()


def resolve_target_detail(context, target: str | None) -> tuple[object | None, str, str]:
    """Returns `(object, bone_name, shape_key_name)` for a finding's `#target`."""
    if not target:
        return None, "", ""
    objs = context.scene.objects
    if target in objs:
        return objs[target], "", ""
    bare = target.split(":", 1)[-1]
    for obj in objs:
        if obj.type == "ARMATURE":
            bones = obj.data.bones
            if target in bones:
                return obj, target, ""
            if bare in bones:
                return obj, bare, ""
    mapped = {v: k for k, v in morph_map(context).items()}
    key_name = mapped.get(target, target)
    for obj in objs:
        keys = getattr(getattr(obj, "data", None), "shape_keys", None)
        if obj.type == "MESH" and keys is not None and key_name in keys.key_blocks:
            return obj, "", key_name
    return None, "", ""


def resolve_target(context, target: str | None):
    """Object named `target`, else the armature with a bone named `target` (or `<mod>:target`)."""
    obj, _, _ = resolve_target_detail(context, target)
    return obj


def attach_findings(context, report: cli.Report) -> None:
    """Shows each finding on the object it names (or the armature/bone or mesh/shape key)."""
    clear_findings(context)
    by_object: dict[str, list[dict]] = {}
    scene = context.scene
    for f in report.findings:
        obj, bone_name, shape_key_name = resolve_target_detail(context, f.target)
        item = scene.fablex.findings.add()
        item.code = f.code
        item.severity = f.severity
        item.what = f.what
        item.how_to_fix = f.how_to_fix
        item.object_name = obj.name if obj is not None else ""
        item.bone_name = bone_name
        if hasattr(item, "shape_key_name"):
            item.shape_key_name = shape_key_name
        if obj is not None:
            by_object.setdefault(obj.name, []).append(
                {
                    "code": f.code,
                    "severity": f.severity,
                    "what": f.what,
                    "how_to_fix": f.how_to_fix,
                    "bone": bone_name,
                    "shape_key": shape_key_name,
                }
            )
    for name, items in by_object.items():
        scene.objects[name][FINDINGS_PROP] = json.dumps(items)


def select_finding_target(context, finding) -> bool:
    """Selects the finding's object and focuses its offending bone or shape key when present."""
    obj = context.scene.objects.get(finding.object_name)
    if obj is None:
        return False
    if getattr(context, "mode", "OBJECT") != "OBJECT":
        bpy.ops.object.mode_set(mode="OBJECT")
    for o in context.view_layer.objects:
        o.select_set(o == obj)
    context.view_layer.objects.active = obj

    bone_name = getattr(finding, "bone_name", "")
    if bone_name and obj.type == "ARMATURE":
        bones = obj.data.bones
        target_bone = bones.get(bone_name) or bones.get(bone_name.split(":", 1)[-1])
        if target_bone is not None:
            for b in bones:
                b.select = b == target_bone
            bones.active = target_bone
            if hasattr(bpy.ops.object, "mode_set"):
                bpy.ops.object.mode_set(mode="POSE")

    shape_key_name = getattr(finding, "shape_key_name", "")
    if shape_key_name and obj.type == "MESH":
        keys = getattr(getattr(obj, "data", None), "shape_keys", None)
        if keys is not None and shape_key_name in keys.key_blocks:
            for idx, kb in enumerate(keys.key_blocks):
                if kb.name == shape_key_name:
                    obj.active_shape_key_index = idx
                    break
    return True


def run_check(context) -> cli.Report:
    """Export, then `fablex mesh check`, then attach findings to objects."""
    exe = fablex_exe(context)
    glb, sidecar = export_gltf(context)
    report = cli.check(exe, str(glb), sidecar=str(sidecar), mod_dir=_mod_dir(context))
    attach_findings(context, report)
    context.scene.fablex.last_gltf = str(glb)
    return report


def run_build(context) -> cli.Report:
    """Export, then `fablex mesh build` (which checks first), then attach findings."""
    exe = fablex_exe(context)
    glb, sidecar = export_gltf(context)
    s = context.scene.fablex
    out = bpy.path.abspath(s.build_out) if s.build_out else None
    mod_dir = _mod_dir(context)
    if out is None and mod_dir is None:
        out = str(work_dir(context) / f"{mesh_name(context)}.modelbin")
    report = cli.build(
        exe,
        str(glb),
        out=out,
        layout=None if s.layout == "GAME" else s.layout,
        sidecar=str(sidecar),
        mod_dir=mod_dir,
    )
    attach_findings(context, report)
    s.last_gltf = str(glb)
    if report.build:
        s.last_build = report.build.get("output", "")
    return report


def import_gltf(path: str):
    """Imports a glTF and returns the new objects."""
    before = set(bpy.data.objects)
    kwargs = {"filepath": path}
    props = bpy.ops.import_scene.gltf.get_rna_type().properties
    if props.get("bone_heuristic") is not None:
        kwargs["bone_heuristic"] = "BLENDER"
    bpy.ops.import_scene.gltf(**kwargs)
    new = [o for o in bpy.data.objects if o not in before]
    # The importer adds a display shape object for bones; it is not part of the character.
    for o in list(new):
        if o.type == "MESH" and not o.vertex_groups and o.users_collection and o.name.startswith("Icosphere"):
            bpy.data.objects.remove(o)
            new.remove(o)
    bpy.context.view_layer.update()
    return new


def import_skeleton(context, source: str):
    """Loads a target skeleton: a `.modelbin` (exported with fablex first) or a skeleton glTF."""
    path = Path(bpy.path.abspath(source))
    if path.suffix.lower() == ".modelbin":
        exe = fablex_exe(context)
        glb = work_dir(context) / f"{path.stem}.skeleton.glb"
        cli.export(exe, str(path), str(glb), skeleton_only=True)
        path = glb
    new = import_gltf(str(path))
    context.scene.fablex.skeleton_path = str(path)
    arms = [o for o in new if o.type == "ARMATURE"]
    return arms[0] if arms else None


def limit_and_normalize(obj, limit: int) -> None:
    """Keeps the `limit` strongest bone weights per vertex and makes each vertex sum to one."""
    deform = _deform_group_indices(obj)
    for v in obj.data.vertices:
        # Copy (group, weight) first: removing a group invalidates the vertex's group list.
        groups = [(g.group, g.weight) for g in v.groups if g.group in deform and g.weight > 0.0]
        groups.sort(key=lambda g: g[1], reverse=True)
        for group, _ in groups[limit:]:
            obj.vertex_groups[group].remove([v.index])
        kept = groups[:limit]
        total = sum(w for _, w in kept)
        if total > 0.0:
            for group, w in kept:
                obj.vertex_groups[group].add([v.index], w / total, "REPLACE")


def _deform_group_indices(obj) -> set[int]:
    arm = obj.find_armature()
    if arm is None:
        return {g.index for g in obj.vertex_groups}
    names = {b.name for b in arm.data.bones if b.use_deform}
    return {g.index for g in obj.vertex_groups if g.name in names}


def transfer_weights(source, target) -> None:
    """Copies bone weights from `source` (a reference body) to `target` by nearest surface."""
    for g in source.vertex_groups:
        if g.name not in target.vertex_groups:
            target.vertex_groups.new(name=g.name)
    mod = target.modifiers.new("fablex_weight_transfer", "DATA_TRANSFER")
    mod.object = source
    mod.use_vert_data = True
    mod.data_types_verts = {"VGROUP_WEIGHTS"}
    mod.vert_mapping = "POLYINTERP_NEAREST"
    mod.layers_vgroup_select_src = "ALL"
    mod.layers_vgroup_select_dst = "NAME"
    with bpy.context.temp_override(object=target, active_object=target):
        bpy.ops.object.modifier_move_to_index(modifier=mod.name, index=0)
        bpy.ops.object.modifier_apply(modifier=mod.name)


def lod_base_name(name: str) -> str:
    stem, _, suffix = name.rpartition("_")
    if stem and suffix.upper().startswith("LOD") and suffix[3:].isdigit():
        return stem
    return name


def generate_lods(context, obj, ratios: list[float]) -> list:
    """Names `obj` `<base>_LOD0` and adds decimated copies `<base>_LOD1..n`.

    Shape keys are removed from the copies (Blender cannot decimate them); morphs are a LOD 0
    feature.
    """
    base = lod_base_name(obj.name)
    obj.name = f"{base}_LOD0"
    out = []
    for i, ratio in enumerate(ratios, start=1):
        name = f"{base}_LOD{i}"
        old = bpy.data.objects.get(name)
        if old is not None:
            bpy.data.objects.remove(old)
        copy = obj.copy()
        copy.data = obj.data.copy()
        copy.name = name
        for coll in obj.users_collection:
            coll.objects.link(copy)
        if copy.data.shape_keys:
            copy.shape_key_clear()
        mod = copy.modifiers.new("fablex_lod", "DECIMATE")
        mod.ratio = ratio
        with context.temp_override(object=copy, active_object=copy):
            bpy.ops.object.modifier_move_to_index(modifier=mod.name, index=0)
            bpy.ops.object.modifier_apply(modifier=mod.name)
        out.append(copy)
    return out


def default_ratios(count: int) -> list[float]:
    """LOD n keeps 0.5^n of the triangles."""
    return [0.5**i for i in range(1, count + 1)]


def env_flag(name: str) -> bool:
    return os.environ.get(name, "") not in ("", "0", "false")
