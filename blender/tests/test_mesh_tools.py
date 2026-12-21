# SPDX-License-Identifier: GPL-3.0-or-later
"""Unit tests for the FableExt Blender add-on (runnable without Blender installed)."""

from __future__ import annotations

import importlib
import importlib.util
import json
import sys
import types
from pathlib import Path

ADDON_DIR = Path(__file__).resolve().parents[1] / "fablex_mesh_tools"


def _load_module(name: str, path: Path):
    spec = importlib.util.spec_from_file_location(name, path)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


cli = _load_module("fablex_mesh_tools_cli_standalone", ADDON_DIR / "cli.py")


class _FakeDictList(list):
    """Mimics Blender's bpy_prop_collection (iterable, indexable by name, supports .get())."""

    def __init__(self, items=()):
        super().__init__(items)

    def __contains__(self, item):
        if isinstance(item, str):
            return any(getattr(x, "name", None) == item for x in self)
        return super().__contains__(item)

    def __getitem__(self, key):
        if isinstance(key, str):
            for x in self:
                if getattr(x, "name", None) == key:
                    return x
            raise KeyError(key)
        return super().__getitem__(key)

    def get(self, name, default=None):
        for x in self:
            if getattr(x, "name", None) == name:
                return x
        return default


class _FakeBone:
    def __init__(self, name: str):
        self.name = name
        self.select = False
        self.use_deform = True


class _FakeBones(_FakeDictList):
    def __init__(self, names):
        super().__init__([_FakeBone(n) for n in names])
        self.active = None


class _FakeShapeKey:
    def __init__(self, name: str):
        self.name = name


class _FakeMaterial(dict):
    def __init__(self, name: str, rna_path: str = "", custom_path: str = ""):
        super().__init__()
        self.name = name
        self.fablex_material = rna_path
        if custom_path:
            self["fablex_material"] = custom_path


class _FakeObj(dict):
    def __init__(self, name: str, obj_type: str, data=None, materials=()):
        super().__init__()
        self.name = name
        self.type = obj_type
        self.data = data
        self.material_slots = [types.SimpleNamespace(material=m) for m in materials]
        self.selected = False
        self.active_shape_key_index = 0

    def select_set(self, val: bool):
        self.selected = val

    def select_get(self) -> bool:
        return self.selected

    def __bool__(self) -> bool:
        return True


def _load_core_with_fake_bpy(monkeypatch):
    fake_bpy = types.ModuleType("bpy")
    fake_bpy.path = types.SimpleNamespace(abspath=lambda p: p)
    modes: list[str] = []
    fake_bpy.ops = types.SimpleNamespace(
        object=types.SimpleNamespace(mode_set=lambda mode="OBJECT": modes.append(mode))
    )
    monkeypatch.setitem(sys.modules, "bpy", fake_bpy)
    pkg = types.ModuleType("fablex_mesh_tools")
    pkg.__path__ = [str(ADDON_DIR)]
    monkeypatch.setitem(sys.modules, "fablex_mesh_tools", pkg)
    monkeypatch.setitem(sys.modules, "fablex_mesh_tools.cli", cli)
    sys.modules.pop("fablex_mesh_tools.core", None)
    core = importlib.import_module("fablex_mesh_tools.core")
    return core, modes


def test_parse_fits_and_layout_enum_items():
    assert cli.parse_fits("my_mod:athletic, my_mod:curvy , my_mod:athletic  ") == [
        "my_mod:athletic",
        "my_mod:curvy",
    ]
    items = cli.layout_enum_items(
        [
            {"id": "fable-v1", "summary": "Retail Fable mesh", "loads_in_game": True},
            {"id": "synthetic-v1", "summary": "Test layout", "loads_in_game": False},
        ]
    )
    assert items[0][0] == "GAME"
    assert items[1] == ("fable-v1", "fable-v1", "Retail Fable mesh")
    assert items[2] == ("synthetic-v1", "synthetic-v1 (test)", "Test layout")


def test_write_sidecar_includes_fits_slot_and_materials(tmp_path):
    out = tmp_path / "hero.fablex.json"
    cli.write_sidecar(
        str(out),
        {
            "target": "Media/Characters/Hero.modelbin",
            "family": "demo:athletic",
            "fits": ["demo:curvy", "demo:tall"],
            "slot": "demo:cloak",
            "materials": {"HeroMat": "Media/Materials/Hero.materialbin"},
            "morphs": {},
            "max_influences": 4,
        },
    )
    parsed = json.loads(out.read_text(encoding="utf-8"))
    assert parsed["schema"] == 1
    assert parsed["fits"] == ["demo:curvy", "demo:tall"]
    assert parsed["slot"] == "demo:cloak"
    assert parsed["materials"] == {"HeroMat": "Media/Materials/Hero.materialbin"}
    assert "morphs" not in parsed


def test_core_sidecar_materials_and_select_finding_bone_and_shape_key(monkeypatch):
    core, modes = _load_core_with_fake_bpy(monkeypatch)

    arm_data = types.SimpleNamespace(bones=_FakeBones(["Root", "Spine", "ExtraTail"]))
    arm = _FakeObj("HeroRig", "ARMATURE", data=arm_data)

    mat_rna = _FakeMaterial("CloakMat", rna_path="Media/Materials/Cloak.materialbin")
    mat_custom = _FakeMaterial("BuckleMat", custom_path="Media/Materials/Buckle.materialbin")
    shape_keys = types.SimpleNamespace(
        key_blocks=_FakeDictList([_FakeShapeKey("Basis"), _FakeShapeKey("Muscle")])
    )
    mesh = _FakeObj(
        "HeroBody",
        "MESH",
        data=types.SimpleNamespace(shape_keys=shape_keys),
        materials=[mat_rna, mat_custom],
    )

    findings_list = []

    class _FindingsCollection(list):
        def add(self):
            item = types.SimpleNamespace(
                code="", severity="", what="", how_to_fix="", object_name="", bone_name="", shape_key_name=""
            )
            self.append(item)
            return item

    settings = types.SimpleNamespace(
        target_path=r"Media\Characters\Cloak.modelbin",
        family="demo:athletic",
        fits="demo:curvy, demo:athletic",
        slot="demo:back_cloak",
        skeleton_path="",
        reference_path="",
        max_influences=4,
        morph_namespace="demo",
        scope="SCENE",
        findings=_FindingsCollection(),
    )
    scene_objs = _FakeDictList([arm, mesh])
    view_objs = types.SimpleNamespace(active=None)
    context = types.SimpleNamespace(
        mode="OBJECT",
        scene=types.SimpleNamespace(name="Scene", objects=scene_objs, fablex=settings),
        view_layer=types.SimpleNamespace(objects=scene_objs),
        selected_objects=[mesh],
    )
    # Give view_layer.objects an `.active` attribute too.
    scene_objs.active = None

    sidecar = core.sidecar_data(context)
    assert sidecar["target"] == "Media/Characters/Cloak.modelbin"
    assert sidecar["fits"] == ["demo:curvy", "demo:athletic"]
    assert sidecar["slot"] == "demo:back_cloak"
    assert sidecar["materials"] == {
        "CloakMat": "Media/Materials/Cloak.materialbin",
        "BuckleMat": "Media/Materials/Buckle.materialbin",
    }
    assert sidecar["morphs"] == {"Muscle": "demo:muscle"}

    report = cli.parse_report(
        {
            "ok": False,
            "diagnostics": [
                {
                    "code": "FX-E620",
                    "severity": "error",
                    "what": "Unknown extra bone",
                    "how_to_fix": "Declare bone",
                    "location": "hero.glb#demo:ExtraTail",
                },
                {
                    "code": "FX-W621",
                    "severity": "warning",
                    "what": "Morph delta small",
                    "how_to_fix": "Check shape key",
                    "location": "hero.glb#demo:muscle",
                },
            ],
        }
    )
    core.attach_findings(context, report)
    assert len(settings.findings) == 2

    bone_finding = settings.findings[0]
    assert bone_finding.object_name == "HeroRig"
    assert bone_finding.bone_name == "ExtraTail"
    assert core.select_finding_target(context, bone_finding) is True
    assert arm.selected is True
    assert arm_data.bones.active.name == "ExtraTail"
    assert "POSE" in modes

    morph_finding = settings.findings[1]
    assert morph_finding.object_name == "HeroBody"
    assert morph_finding.shape_key_name == "Muscle"
    assert core.select_finding_target(context, morph_finding) is True
    assert mesh.selected is True
    assert mesh.active_shape_key_index == 1
