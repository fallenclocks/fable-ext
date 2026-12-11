# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (c) 2026 FableExt contributors
"""FableExt Mesh Tools: a thin Blender front end for `fablex mesh`.

Export writes glTF and a sidecar, runs `fablex mesh check` (or `build`) and shows each finding on
the object it belongs to. Helpers load a target skeleton, transfer, limit and normalize weights,
and make LODs. The add-on never reads or writes `.modelbin` bytes itself.
"""

from __future__ import annotations

import bpy
from bpy.props import (
    CollectionProperty,
    EnumProperty,
    IntProperty,
    PointerProperty,
    StringProperty,
)

from . import cli, core


class FABLEX_Preferences(bpy.types.AddonPreferences):
    bl_idname = __package__

    fablex_path: StringProperty(
        name="fablex program",
        description="Path to fablex (fablex.exe on Windows). Empty: use the FABLEX variable or PATH",
        subtype="FILE_PATH",
        default="",
    )

    def draw(self, context):
        self.layout.prop(self, "fablex_path")


class FABLEX_Finding(bpy.types.PropertyGroup):
    code: StringProperty()
    severity: StringProperty()
    what: StringProperty()
    how_to_fix: StringProperty()
    object_name: StringProperty()
    bone_name: StringProperty()


def _layout_items(self, context):
    return [
        ("GAME", "Game layout", "The game's own layout (not known yet: build will say so)"),
        ("synthetic-v1", "synthetic-v1 (test)", "Test layout: checks the whole pipeline, the game cannot load it"),
    ]


class FABLEX_SceneSettings(bpy.types.PropertyGroup):
    mod_dir: StringProperty(name="Mod folder", subtype="DIR_PATH", description="The mod's folder (with manifest.json)")
    target_path: StringProperty(
        name="Game path",
        description="Path under the mod's assets/ folder the mesh is built to, spelled like the game's file",
    )
    mesh_name: StringProperty(name="File name", description="Name of the exported glTF (default: scene name)")
    family: StringProperty(name="Body family", description="Body family this mesh is, or is made for")
    skeleton_path: StringProperty(
        name="Target skeleton",
        subtype="FILE_PATH",
        description="Skeleton glTF exported by fablex (Load Skeleton sets it)",
    )
    reference_path: StringProperty(name="Reference data", subtype="FILE_PATH", description="Body family reference JSON")
    max_influences: IntProperty(
        name="Max bones per vertex", default=0, min=0, max=16, description="0: the game's limit"
    )
    morph_namespace: StringProperty(
        name="Morph channels of",
        description=(
            "Mod ID whose morph channels plain shape key names drive (Muscle becomes <mod_id>:muscle). "
            "Leave empty when shape keys are already named <mod_id>:<name>"
        ),
    )
    work_dir: StringProperty(name="Export folder", subtype="DIR_PATH", description="Where glTF files are written")
    build_out: StringProperty(name="Build to", subtype="FILE_PATH", description="Output file (default: in the mod)")
    layout: EnumProperty(name="Layout", items=_layout_items)
    scope: EnumProperty(
        name="Export",
        items=[
            ("SCENE", "Scene", "Every mesh and armature in the scene"),
            ("COLLECTION", "Active collection", "Objects in the active collection"),
            ("SELECTED", "Selected", "Selected objects"),
        ],
        default="SCENE",
    )
    lod_count: IntProperty(name="LODs to add", default=2, min=1, max=7)
    findings: CollectionProperty(type=FABLEX_Finding)
    last_gltf: StringProperty()
    last_build: StringProperty()


def _report(op, report: cli.Report) -> None:
    errors = len(report.errors)
    warnings = len(report.findings) - errors
    if errors:
        op.report({"ERROR"}, f"fablex: {errors} error(s), {warnings} warning(s). See the FableExt panel.")
    elif warnings:
        op.report({"WARNING"}, f"fablex: {warnings} warning(s). See the FableExt panel.")
    else:
        op.report({"INFO"}, "fablex: no problems found")


class FABLEX_OT_check(bpy.types.Operator):
    """Export to glTF and run fablex mesh check"""

    bl_idname = "fablex.check"
    bl_label = "Export and Check"

    def execute(self, context):
        try:
            report = core.run_check(context)
        except cli.CliError as e:
            self.report({"ERROR"}, str(e))
            return {"CANCELLED"}
        _report(self, report)
        return {"FINISHED"}


class FABLEX_OT_build(bpy.types.Operator):
    """Export to glTF and run fablex mesh build (checks first, writes nothing on errors)"""

    bl_idname = "fablex.build"
    bl_label = "Build Mesh"

    def execute(self, context):
        try:
            report = core.run_build(context)
        except cli.CliError as e:
            self.report({"ERROR"}, str(e))
            return {"CANCELLED"}
        _report(self, report)
        if report.build:
            self.report({"INFO"}, f"Built {report.build.get('output')}")
        return {"FINISHED"}


class FABLEX_OT_import_skeleton(bpy.types.Operator):
    """Load a target skeleton (a game .modelbin through fablex, or a skeleton glTF)"""

    bl_idname = "fablex.import_skeleton"
    bl_label = "Load Skeleton"

    filepath: StringProperty(subtype="FILE_PATH")
    filter_glob: StringProperty(default="*.modelbin;*.glb;*.gltf", options={"HIDDEN"})

    def invoke(self, context, event):
        context.window_manager.fileselect_add(self)
        return {"RUNNING_MODAL"}

    def execute(self, context):
        try:
            arm = core.import_skeleton(context, self.filepath)
        except cli.CliError as e:
            self.report({"ERROR"}, str(e))
            return {"CANCELLED"}
        if arm is None:
            self.report({"WARNING"}, "The file has no skeleton")
        return {"FINISHED"}


class FABLEX_OT_limit_normalize(bpy.types.Operator):
    """Keep the strongest bone weights per vertex and make them add up to one"""

    bl_idname = "fablex.limit_normalize"
    bl_label = "Limit and Normalize Weights"
    bl_options = {"REGISTER", "UNDO"}

    limit: IntProperty(name="Bones per vertex", default=4, min=1, max=16)

    def execute(self, context):
        meshes = [o for o in context.selected_objects if o.type == "MESH"]
        for obj in meshes:
            core.limit_and_normalize(obj, self.limit)
        self.report({"INFO"}, f"Limited and normalized {len(meshes)} mesh(es)")
        return {"FINISHED"}


class FABLEX_OT_transfer_weights(bpy.types.Operator):
    """Copy bone weights from the active object (a reference body) to the other selected meshes"""

    bl_idname = "fablex.transfer_weights"
    bl_label = "Transfer Weights from Active"
    bl_options = {"REGISTER", "UNDO"}

    def execute(self, context):
        source = context.active_object
        targets = [o for o in context.selected_objects if o.type == "MESH" and o != source]
        if source is None or source.type != "MESH" or not targets:
            self.report({"ERROR"}, "Select the meshes to weight, then the reference body last (active)")
            return {"CANCELLED"}
        for t in targets:
            core.transfer_weights(source, t)
        return {"FINISHED"}


class FABLEX_OT_generate_lods(bpy.types.Operator):
    """Rename the active mesh to _LOD0 and add decimated _LOD1.._LODn copies"""

    bl_idname = "fablex.generate_lods"
    bl_label = "Generate LODs"
    bl_options = {"REGISTER", "UNDO"}

    def execute(self, context):
        obj = context.active_object
        if obj is None or obj.type != "MESH":
            self.report({"ERROR"}, "Select a mesh")
            return {"CANCELLED"}
        count = context.scene.fablex.lod_count
        core.generate_lods(context, obj, core.default_ratios(count))
        return {"FINISHED"}


class FABLEX_OT_select_finding(bpy.types.Operator):
    """Select the object this finding belongs to"""

    bl_idname = "fablex.select_finding"
    bl_label = "Select"

    index: IntProperty()

    def execute(self, context):
        f = context.scene.fablex.findings[self.index]
        obj = context.scene.objects.get(f.object_name)
        if obj is None:
            return {"CANCELLED"}
        for o in context.view_layer.objects:
            o.select_set(o == obj)
        context.view_layer.objects.active = obj
        return {"FINISHED"}


class FABLEX_PT_panel(bpy.types.Panel):
    bl_label = "FableExt"
    bl_space_type = "VIEW_3D"
    bl_region_type = "UI"
    bl_category = "FableExt"

    def draw(self, context):
        s = context.scene.fablex
        col = self.layout.column()
        for prop in (
            "mod_dir",
            "target_path",
            "family",
            "skeleton_path",
            "reference_path",
            "max_influences",
            "morph_namespace",
            "scope",
        ):
            col.prop(s, prop)
        col.operator(FABLEX_OT_import_skeleton.bl_idname, icon="ARMATURE_DATA")
        row = col.row(align=True)
        row.operator(FABLEX_OT_limit_normalize.bl_idname)
        row.operator(FABLEX_OT_transfer_weights.bl_idname)
        row = col.row(align=True)
        row.prop(s, "lod_count")
        row.operator(FABLEX_OT_generate_lods.bl_idname)
        col.separator()
        col.prop(s, "layout")
        row = col.row(align=True)
        row.operator(FABLEX_OT_check.bl_idname, icon="CHECKMARK")
        row.operator(FABLEX_OT_build.bl_idname, icon="EXPORT")
        if s.findings:
            box = self.layout.box()
            for i, f in enumerate(s.findings):
                icon = "ERROR" if f.severity == "error" else "INFO"
                row = box.row()
                op = row.operator(FABLEX_OT_select_finding.bl_idname, text=f"{f.code} {f.object_name}", icon=icon)
                op.index = i
                box.label(text=f.what)
                if f.how_to_fix:
                    box.label(text=f"Fix: {f.how_to_fix}")


CLASSES = (
    FABLEX_Preferences,
    FABLEX_Finding,
    FABLEX_SceneSettings,
    FABLEX_OT_check,
    FABLEX_OT_build,
    FABLEX_OT_import_skeleton,
    FABLEX_OT_limit_normalize,
    FABLEX_OT_transfer_weights,
    FABLEX_OT_generate_lods,
    FABLEX_OT_select_finding,
    FABLEX_PT_panel,
)


def register():
    for cls in CLASSES:
        bpy.utils.register_class(cls)
    bpy.types.Scene.fablex = PointerProperty(type=FABLEX_SceneSettings)


def unregister():
    del bpy.types.Scene.fablex
    for cls in reversed(CLASSES):
        bpy.utils.unregister_class(cls)
