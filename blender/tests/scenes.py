# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (c) 2026 FableExt contributors
"""Builds the synthetic test scenes by script: no .blend files and no game assets are stored.

The base scene is the practice character from `fablex mesh sample`: its skeleton is exported by
fablex and loaded with the add-on's own Load Skeleton helper, then a skinned torso is modelled
around it with a UV map, a material, a morph target (shape key), one extra bone ("tail") and LODs
made by the add-on's Generate LODs helper.
"""

from __future__ import annotations

import json
import math
from pathlib import Path

import bpy

from fablex_mesh_tools import core

MOD_ID = "testmod"
# The shape key is named like the morph channel the test mod declares, so nothing is unlinked.
BELLY = f"{MOD_ID}:belly"
FAMILY = "fablex_sample:body"
GAME_MATERIAL = "sample/skin.materialbin"
TARGET = "characters/test/body.modelbin"

#: (height in Blender Z, radius, bone) per ring of the torso.
RINGS = [
    (1.00, 0.16, "pelvis"),
    (1.12, 0.15, "spine_01"),
    (1.30, 0.17, "spine_02"),
    (1.55, 0.07, "neck"),
    (1.65, 0.10, "head"),
    (1.85, 0.08, "head"),
]
SEGMENTS = 16


def clear() -> None:
    """Empties the scene and orphan data."""
    for obj in list(bpy.data.objects):
        bpy.data.objects.remove(obj)
    for coll in (bpy.data.meshes, bpy.data.armatures, bpy.data.materials):
        for item in list(coll):
            coll.remove(item)
    bpy.context.view_layer.update()
    s = bpy.context.scene.fablex
    s.findings.clear()


def set_active(obj) -> None:
    vl = bpy.context.view_layer
    vl.update()
    for o in vl.objects:
        if o is not None:
            o.select_set(o == obj)
    vl.objects.active = obj


def add_bone(arm, name: str, parent: str | None, head, tail, deform: bool = True) -> None:
    set_active(arm)
    bpy.ops.object.mode_set(mode="EDIT")
    eb = arm.data.edit_bones.new(name)
    eb.head = head
    eb.tail = tail
    eb.use_deform = deform
    if parent:
        eb.parent = arm.data.edit_bones[parent]
    bpy.ops.object.mode_set(mode="OBJECT")


def make_material(name: str, game_path: str | None):
    mat = bpy.data.materials.new(name)
    if game_path:
        mat["fablex_material"] = game_path
    return mat


def torso_mesh(name: str, arm) -> bpy.types.Object:
    """A skinned tube around the spine with a UV map, a shape key and a back strip on the tail."""
    verts, faces, uvs_per_vert = [], [], []
    for r, (z, radius, _) in enumerate(RINGS):
        for s in range(SEGMENTS):
            a = 2 * math.pi * s / SEGMENTS
            verts.append((math.cos(a) * radius, math.sin(a) * radius, z))
            uvs_per_vert.append((s / SEGMENTS, r / (len(RINGS) - 1)))
    for r in range(len(RINGS) - 1):
        for s in range(SEGMENTS):
            a = r * SEGMENTS + s
            b = r * SEGMENTS + (s + 1) % SEGMENTS
            faces.append((a, b, b + SEGMENTS, a + SEGMENTS))
    me = bpy.data.meshes.new(name)
    me.from_pydata(verts, [], faces)
    uv = me.uv_layers.new(name="UVMap")
    for loop in me.loops:
        u, v = uvs_per_vert[loop.vertex_index]
        uv.data[loop.index].uv = (u, v)
    me.update()
    obj = bpy.data.objects.new(name, me)
    bpy.context.scene.collection.objects.link(obj)
    obj.data.materials.append(bpy.data.materials.get("Skin") or make_material("Skin", GAME_MATERIAL))

    # Weights: each ring follows its bone, blended a quarter towards the next ring's bone;
    # the back of the lowest ring also follows the extra "tail" bone.
    for _, _, bone in RINGS:
        if bone not in obj.vertex_groups:
            obj.vertex_groups.new(name=bone)
    obj.vertex_groups.new(name="tail")
    for r, (_, _, bone) in enumerate(RINGS):
        nxt = RINGS[r + 1][2] if r + 1 < len(RINGS) else bone
        for s in range(SEGMENTS):
            i = r * SEGMENTS + s
            if r == 0 and math.sin(2 * math.pi * s / SEGMENTS) > 0.5:
                obj.vertex_groups[bone].add([i], 0.5, "REPLACE")
                obj.vertex_groups["tail"].add([i], 0.5, "REPLACE")
            elif nxt != bone:
                obj.vertex_groups[bone].add([i], 0.75, "REPLACE")
                obj.vertex_groups[nxt].add([i], 0.25, "REPLACE")
            else:
                obj.vertex_groups[bone].add([i], 1.0, "REPLACE")

    # Shape key: the belly (front, -Y in Blender) of rings 1 and 2 pushes forward.
    obj.shape_key_add(name="Basis")
    belly = obj.shape_key_add(name=BELLY)
    for r in (1, 2):
        for s in range(SEGMENTS):
            i = r * SEGMENTS + s
            push = max(0.0, -math.sin(2 * math.pi * s / SEGMENTS)) * 0.04
            co = belly.data[i].co
            belly.data[i].co = (co.x, co.y - push, co.z)

    obj.parent = arm
    mod = obj.modifiers.new("Armature", "ARMATURE")
    mod.object = arm
    return obj


def base_scene(work: Path, skeleton_glb: Path, reference: Path) -> dict:
    """The clean scene. Returns its objects by role."""
    clear()
    ctx = bpy.context
    arm = core.import_skeleton(ctx, str(skeleton_glb))
    arm.name = "Rig"
    add_bone(arm, "tail", "pelvis", (0.0, 0.12, 1.0), (0.0, 0.35, 0.9))
    body = torso_mesh("Body", arm)
    set_active(body)
    lods = core.generate_lods(ctx, body, [0.5])
    for obj in [body, *lods]:
        core.limit_and_normalize(obj, 4)

    mod_dir = work / "mods" / MOD_ID
    mod_dir.mkdir(parents=True, exist_ok=True)
    (mod_dir / "manifest.json").write_text(
        json.dumps(
            {"schema_version": 1, "mod_id": MOD_ID, "name": "Test mod", "version": "1.0.0", "abi_version": "0.2"}
        ),
        encoding="utf-8",
    )
    (mod_dir / "character").mkdir(exist_ok=True)
    (mod_dir / "character" / "morphs.json").write_text(
        json.dumps({"channels": [{"id": BELLY, "description": "Belly forward"}]}),
        encoding="utf-8",
    )
    s = ctx.scene.fablex
    s.mod_dir = str(mod_dir)
    s.target_path = TARGET
    s.family = FAMILY
    s.reference_path = str(reference)
    s.max_influences = 4
    s.work_dir = str(work / "export")
    s.mesh_name = "body"
    s.layout = "synthetic-v1"
    s.scope = "SCENE"
    s.morph_namespace = ""
    return {"armature": arm, "lod0": body, "lod1": lods[0], "mod_dir": mod_dir}


def snapshot(context) -> dict:
    """What the round trip must keep, per mesh object (in Blender space)."""
    out = {"meshes": {}, "bones": set()}
    for obj in context.scene.objects:
        if obj.type == "ARMATURE":
            out["bones"] |= {b.name.split(":", 1)[-1] for b in obj.data.bones if b.use_deform}
        if obj.type != "MESH" or not obj.vertex_groups and obj.name.startswith("Icosphere"):
            continue
        me = obj.data
        me.calc_loop_triangles()
        names = {g.index: g.name.split(":", 1)[-1] for g in obj.vertex_groups}
        by_pos = {}
        keys = {}
        if me.shape_keys:
            for kb in me.shape_keys.key_blocks[1:]:
                keys[kb.name] = kb
        for v in me.vertices:
            p = obj.matrix_world @ v.co
            k = (round(p.x, 4), round(p.y, 4), round(p.z, 4))
            weights = {names[g.group]: round(g.weight, 3) for g in v.groups if g.weight > 0.0}
            deltas = {n: tuple(round(c, 4) for c in (kb.data[v.index].co - v.co)) for n, kb in keys.items()}
            by_pos[k] = (weights, deltas)
        out["meshes"][obj.name] = {
            "triangles": len(me.loop_triangles),
            "positions": by_pos,
            "shape_keys": sorted(keys),
            "materials": [m.name for m in me.materials if m],
        }
    return out
