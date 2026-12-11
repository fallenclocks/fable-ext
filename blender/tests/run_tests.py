# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (c) 2026 FableExt contributors
"""Headless tests for the FableExt Blender add-on.

Run inside Blender:
    blender --background --factory-startup --python blender/tests/run_tests.py -- --fablex target/debug/fablex
or with the `bpy` module from PyPI:
    python blender/tests/run_tests.py --fablex target/debug/fablex

Every scene is built by script (see scenes.py). Each run exports, checks, builds with the
synthetic test layout, exports the build back to glTF, re-imports it and compares it with the
source; then one deliberately broken scene per lint rule must produce that rule's code on the
right object. Rules that a Blender export cannot trigger are covered by `cargo test` instead
(listed in RUST_ONLY).
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))  # the add-on package
sys.path.insert(0, str(HERE))  # scenes.py

import bpy  # noqa: E402

import fablex_mesh_tools  # noqa: E402
import scenes  # noqa: E402
from fablex_mesh_tools import cli, core  # noqa: E402

#: Lint codes a Blender export cannot produce, and the cargo test that covers each.
RUST_ONLY = {
    "FX-E220": "bones are planned as extra bones or FX-E234; bad indices: crates/fablex-cli/tests/mesh_lint.rs",
    "FX-E226": "needs a material's expected layout from a game decoder: mesh_lint.rs",
    "FX-E223": "Blender's glTF exporter normalizes weights: mesh_lint.rs",
    "FX-E228": "the add-on always exports tangents: mesh_lint.rs",
    "FX-E231": "Blender's glTF exporter does not write invalid numbers: mesh_lint.rs",
    "FX-E232": "Blender writes exact bounds: mesh_lint.rs",
    "FX-E233": "path letter case across mods, not a mesh: mesh_lint.rs",
}

FABLEX = ""
WORK = Path()
SKELETON = Path()
REFERENCE = Path()


def fablex(*args: str) -> subprocess.CompletedProcess:
    return subprocess.run([FABLEX, *args], capture_output=True, text=True, check=False)


def setUpModule():  # noqa: N802
    global WORK, SKELETON, REFERENCE
    WORK = Path(tempfile.mkdtemp(prefix="fablex_blender_"))
    sample = WORK / "sample"
    out = fablex("mesh", "sample", str(sample))
    assert out.returncode == 0, out.stderr
    SKELETON = sample / "sample_skeleton.glb"
    out = fablex("mesh", "export", str(sample / "sample_body.modelbin"), "--skeleton-only", "-o", str(SKELETON))
    assert out.returncode == 0, out.stderr
    REFERENCE = sample / "sample_body.reference.json"
    try:
        fablex_mesh_tools.register()
    except ValueError:
        pass  # already registered (a second run in the same session)


def fresh(name: str) -> dict:
    work = WORK / name
    work.mkdir(parents=True, exist_ok=True)
    return scenes.base_scene(work, SKELETON, REFERENCE)


def describe(report: cli.Report) -> str:
    return "\n".join(f"  {f.code} {f.severity} {f.target}: {f.what}" for f in report.findings)


class CliWrapper(unittest.TestCase):
    def test_version_and_layouts(self):
        self.assertGreaterEqual(cli.check_version(FABLEX), cli.MIN_CLI_VERSION)
        ids = [layout["id"] for layout in cli.layouts(FABLEX)]
        self.assertIn("synthetic-v1", ids)

    def test_missing_program_is_reported_plainly(self):
        with self.assertRaises(cli.CliError) as e:
            cli.find_fablex(str(WORK / "nope" / "fablex"))
        self.assertIn("not found", str(e.exception))

    def test_finding_target_parsing(self):
        r = cli.parse_report(
            {
                "ok": False,
                "diagnostics": [{"code": "FX-E221", "severity": "error", "what": "x", "location": "a.glb#Body_LOD0"}],
            }
        )
        self.assertEqual(r.findings[0].target, "Body_LOD0")
        self.assertFalse(r.ok)


class RoundTrip(unittest.TestCase):
    def test_export_check_build_reimport_compare(self):
        objs = fresh("roundtrip")
        ctx = bpy.context
        before = scenes.snapshot(ctx)

        report = core.run_check(ctx)
        self.assertEqual(report.errors, [], "clean scene has errors:\n" + describe(report))
        self.assertEqual(report.findings, [], "clean scene has findings:\n" + describe(report))

        report = core.run_build(ctx)
        self.assertIsNotNone(report.build, describe(report))
        built = Path(report.build["output"])
        self.assertTrue(built.is_file())
        self.assertEqual(built, objs["mod_dir"] / "assets" / scenes.TARGET)
        self.assertEqual(report.build["extra_bones"], [f"{scenes.MOD_ID}:tail"])

        # Extra bone declared automatically for the core (#76).
        declared = json.loads((objs["mod_dir"] / "character" / "extra_bones.json").read_text())
        self.assertEqual([(b["id"], b["parent"]) for b in declared["bones"]], [(f"{scenes.MOD_ID}:tail", "pelvis")])
        self.assertEqual(declared["bones"][0]["used_by"], [f"assets/{scenes.TARGET}"])

        # The build reads back through fablex.
        back = WORK / "roundtrip" / "back.glb"
        out = fablex("mesh", "export", str(built), "-o", str(back))
        self.assertEqual(out.returncode, 0, out.stderr)
        scenes.clear()
        core.import_gltf(str(back))
        after = scenes.snapshot(ctx)

        self.assertEqual(after["bones"], before["bones"])
        self.assertEqual(sorted(after["meshes"]), sorted(before["meshes"]))
        for name, src in before["meshes"].items():
            got = after["meshes"][name]
            with self.subTest(mesh=name):
                self.assertEqual(got["triangles"], src["triangles"])
                self.assertEqual(got["shape_keys"], src["shape_keys"])
                self.assertEqual(got["materials"], [scenes.GAME_MATERIAL])
                self.assertEqual(sorted(got["positions"]), sorted(src["positions"]))
                for pos, (weights, deltas) in src["positions"].items():
                    gw, gd = got["positions"][pos]
                    self.assertEqual(sorted(gw), sorted(weights), f"bones at {pos}")
                    for bone, w in weights.items():
                        self.assertAlmostEqual(gw[bone], w, delta=2e-3, msg=f"{bone} at {pos}")
                    for key, d in deltas.items():
                        for a, b in zip(gd[key], d, strict=True):
                            self.assertAlmostEqual(a, b, delta=2e-4, msg=f"{key} at {pos}")

    def test_shipping_the_test_layout_is_flagged(self):
        objs = fresh("ship")
        report = core.run_build(bpy.context)
        self.assertIsNotNone(report.build, describe(report))
        out = fablex("mesh", "check", str(objs["mod_dir"]), "--json")
        codes = [d["code"] for d in json.loads(out.stdout)["diagnostics"]]
        self.assertIn("FX-E236", codes)

    def test_rebuild_keeps_extra_bones_stable(self):
        objs = fresh("rebuild")
        core.run_build(bpy.context)
        path = objs["mod_dir"] / "character" / "extra_bones.json"
        first = path.read_text()
        report = core.run_build(bpy.context)
        self.assertEqual(report.build["extra_bones_added"], [])
        self.assertEqual(path.read_text(), first)


class Helpers(unittest.TestCase):
    def test_limit_and_normalize(self):
        objs = fresh("helpers")
        body = objs["lod0"]
        v = body.data.vertices[0]
        for name in ("spine_01", "spine_02", "neck", "head", "pelvis"):
            body.vertex_groups[name].add([v.index], 0.3, "ADD")
        core.limit_and_normalize(body, 4)
        weights = [g.weight for g in body.data.vertices[0].groups if g.weight > 0]
        self.assertLessEqual(len(weights), 4)
        self.assertAlmostEqual(sum(weights), 1.0, places=4)

    def test_generate_lods_names(self):
        objs = fresh("lods")
        self.assertEqual(objs["lod0"].name, "Body_LOD0")
        self.assertEqual(objs["lod1"].name, "Body_LOD1")
        self.assertLess(len(objs["lod1"].data.polygons), len(objs["lod0"].data.polygons))
        self.assertIsNone(objs["lod1"].data.shape_keys)

    def test_transfer_weights(self):
        objs = fresh("transfer")
        body = objs["lod0"]
        copy = body.copy()
        copy.data = body.data.copy()
        copy.name = "Shirt"
        bpy.context.scene.collection.objects.link(copy)
        copy.vertex_groups.clear()
        core.transfer_weights(body, copy)
        self.assertIn("spine_01", copy.vertex_groups)
        self.assertTrue(any(g.weight > 0 for v in copy.data.vertices for g in v.groups))


class BrokenScenes(unittest.TestCase):
    """One deliberately broken scene per lint rule a Blender export can trigger."""

    def expect(self, code: str, target: str | None, report: cli.Report | None = None):
        report = report or core.run_check(bpy.context)
        hits = [f for f in report.findings if f.code == code]
        self.assertTrue(hits, f"expected {code}, got:\n{describe(report)}")
        if target is not None:
            self.assertIn(target, [f.target for f in hits], describe(report))
            # The panel lists it on the object it belongs to.
            names = [f.object_name for f in bpy.context.scene.fablex.findings if f.code == code]
            owner = core.resolve_target(bpy.context, target)
            self.assertIn(owner.name, names)
        return hits

    def test_e221_vertex_without_weights(self):
        objs = fresh("e221")
        body = objs["lod0"]
        for g in body.vertex_groups:
            g.remove([0])
        self.expect("FX-E221", "Body_LOD0")

    def test_e222_too_many_bones(self):
        objs = fresh("e222")
        body = objs["lod0"]
        for name in ("spine_01", "spine_02", "neck", "head", "pelvis"):
            body.vertex_groups[name].add([0], 0.2, "REPLACE")
        self.expect("FX-E222", "Body_LOD0")

    def test_e224_missing_lod0(self):
        objs = fresh("e224")
        bpy.data.objects.remove(objs["lod0"])
        self.expect("FX-E224", None)

    def test_e225_lod_uses_other_material(self):
        objs = fresh("e225")
        objs["lod1"].data.materials[0] = scenes.make_material("Other", "sample/other.materialbin")
        self.expect("FX-E225", None)

    def test_e227_no_uv_map(self):
        objs = fresh("e227")
        me = objs["lod1"].data
        me.uv_layers.remove(me.uv_layers[0])
        self.expect("FX-E227", "Body_LOD1")

    def test_e229_wrong_body_family(self):
        fresh("e229")
        bpy.context.scene.fablex.family = "othermod:body"
        self.expect("FX-E229", None)

    def test_e230_degenerate_triangle(self):
        objs = fresh("e230")
        me = objs["lod0"].data
        poly = me.polygons[0]
        a, b = poly.vertices[0], poly.vertices[1]
        me.vertices[b].co = me.vertices[a].co.copy()
        if me.shape_keys:
            for kb in me.shape_keys.key_blocks:
                kb.data[b].co = kb.data[a].co.copy()
        self.expect("FX-E230", "Body_LOD0")

    def test_e234_extra_bone_without_parent(self):
        objs = fresh("e234")
        arm = objs["armature"]
        scenes.add_bone(arm, "floating", None, (0.5, 0.0, 1.0), (0.5, 0.0, 1.2))
        objs["lod0"].vertex_groups.new(name="floating").add([0], 0.5, "REPLACE")
        core.limit_and_normalize(objs["lod0"], 4)
        self.expect("FX-E234", "floating")

    def test_e235_lod_number_too_high(self):
        objs = fresh("e235")
        objs["lod1"].name = "Body_LOD9"
        self.expect("FX-E235", "Body_LOD9")

    def test_e235_part_without_material(self):
        objs = fresh("e235m")
        objs["lod1"].data.materials.clear()
        hits = self.expect("FX-E235", "Body_LOD1")
        self.assertEqual(hits[0].severity, "warning")

    def test_plain_shape_key_needs_a_channel(self):
        objs = fresh("morphplain")
        objs["lod0"].data.shape_keys.key_blocks[scenes.BELLY].name = "Belly"
        hits = self.expect("FX-E235", "Belly")
        self.assertEqual(hits[0].severity, "warning")
        # With the channel namespace set, the sidecar maps Belly to testmod:belly.
        bpy.context.scene.fablex.morph_namespace = scenes.MOD_ID
        report = core.run_check(bpy.context)
        self.assertEqual([f for f in report.findings if f.code == "FX-E235"], [], describe(report))
        sidecar = json.loads((WORK / "morphplain" / "export" / "body.fablex.json").read_text())
        self.assertEqual(sidecar["morphs"], {"Belly": scenes.BELLY})

    def test_build_refuses_broken_scene(self):
        objs = fresh("refuse")
        for g in objs["lod0"].vertex_groups:
            g.remove([0])
        report = core.run_build(bpy.context)
        self.assertIsNone(report.build)
        self.assertFalse((objs["mod_dir"] / "assets" / scenes.TARGET).exists())

    def test_every_rule_is_covered(self):
        """Each FX-E22x/E23x code has a broken scene here or is listed in RUST_ONLY."""
        here = {name.split("_")[1].upper() for name in dir(self) if name.startswith("test_e2")}
        covered = {f"FX-{c}" for c in here} | set(RUST_ONLY) | {"FX-E236"}
        expected = {f"FX-E{n}" for n in range(220, 237)}
        self.assertEqual(expected - covered, set())


def main(argv: list[str]) -> int:
    global FABLEX
    parser = argparse.ArgumentParser()
    parser.add_argument("--fablex", default=os.environ.get("FABLEX", "fablex"))
    parser.add_argument("-k", dest="pattern", default=None, help="only tests whose name contains this")
    args = parser.parse_args(argv)
    FABLEX = str(Path(args.fablex).resolve()) if Path(args.fablex).exists() else args.fablex
    os.environ["FABLEX"] = FABLEX
    print(f"Blender {bpy.app.version_string}, fablex {FABLEX}")
    loader = unittest.TestLoader()
    if args.pattern:
        loader.testNamePatterns = [f"*{args.pattern}*"]
    suite = loader.loadTestsFromModule(sys.modules[__name__])
    result = unittest.TextTestRunner(verbosity=2).run(suite)
    return 0 if result.wasSuccessful() else 1


if __name__ == "__main__":
    argv = sys.argv[sys.argv.index("--") + 1 :] if "--" in sys.argv else sys.argv[1:]
    code = main(argv)
    sys.stdout.flush()
    if Path(bpy.app.binary_path or "python").stem.lower().startswith("blender"):
        # Inside the Blender program, which would exit 0 whatever happened.
        os._exit(code)
    sys.exit(code)
