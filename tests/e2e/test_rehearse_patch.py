"""Game-free checks for the patch rehearsal driver. Do not start Cargo or the CLI."""

import hashlib
import importlib.util
import json
import tomllib
from pathlib import Path
from unittest.mock import patch

import pytest

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location(
    "rehearse_patch", ROOT / "scripts/selftest/rehearse_patch.py"
)
assert spec and spec.loader
drill = importlib.util.module_from_spec(spec)
spec.loader.exec_module(drill)


def test_explicit_checkout_must_match_the_pin(tmp_path):
    with patch.object(drill, "run", return_value=b"wrong-head") as run:
        with pytest.raises(RuntimeError, match="Expected Sledgehammer"):
            drill.checkout(tmp_path)
        run.assert_called_once_with("git", "-C", tmp_path.resolve(), "rev-parse", "HEAD")


@pytest.mark.parametrize(
    "status",
    [b"", b"?? .cargo-ok\0", b"M  source.rs\0", b" M source.rs\0", b"?? .cargo-ok\0?? source.rs\0"],
)
def test_checkout_requires_clean_sources(tmp_path, status):
    with (ROOT / "Cargo.toml").open("rb") as manifest:
        pin = tomllib.load(manifest)["workspace"]["dependencies"]["sledgehammer-discover"]["rev"]
    with patch.object(drill, "run", side_effect=[pin.encode(), status]) as run:
        if b"source.rs" in status:
            with pytest.raises(RuntimeError, match="local changes") as exc:
                drill.checkout(tmp_path)
            assert "source.rs" not in str(exc.value)
        else:
            assert drill.checkout(tmp_path) == (tmp_path.resolve(), pin)
        assert "--untracked-files=all" in run.call_args.args


def test_patch_exporter_reuses_only_the_same_revision(tmp_path):
    cli = tmp_path / "fablex"
    cli.touch()
    targets = []
    for revision in ("a" * 40, "a" * 39 + "b", "a" * 40):
        with (
            patch.object(drill, "checkout", return_value=(tmp_path, revision)),
            patch.object(drill, "exact_test") as exact,
            patch.object(drill, "previews"),
        ):
            drill.rehearse(tmp_path, cli)
        args = exact.call_args_list[0].args
        assert args[0] == drill.EXPORT
        targets.append(args[args.index("--target-dir") + 1])
    assert targets[0] == targets[2]
    assert targets[0] != targets[1]


def test_zero_successful_tests_is_not_a_pass():
    with patch.object(drill, "run", return_value=b"test result: ok. 0 passed") as run:
        with pytest.raises(RuntimeError, match="Expected a passing test"):
            drill.exact_test(drill.GAMEPLAY, ignored=True)
        assert "--ignored" in run.call_args.args
        assert run.call_args.args[-2:] == ("--exact", drill.GAMEPLAY)


def test_preview_and_scan_must_both_match_field_movement():
    expected = {"health.get": 4160, "health.set": 4224, "health.value": 40}
    offsets = {key: hex(value) for key, value in expected.items()}
    table = {"ids": dict.fromkeys(expected), "builds": {"c": {"offsets": offsets}}}
    resolved = {key: {"rva": value} for key, value in offsets.items()}
    scan = {"exe_sha256": "c", "known_build": True, "resolved": resolved, "failed": {}}
    drill.check_build("C", expected, table, scan, "c")
    with pytest.raises(RuntimeError, match="field movement"):
        drill.check_build("C", {**expected, "health.value": 32}, table, scan, "c")
    with (
        patch.dict(offsets, {"health.value": "0x20"}),
        pytest.raises(RuntimeError, match="preview offsets"),
    ):
        drill.check_build("C", expected, table, scan, "c")
    with (
        patch.dict(resolved, {"health.get": {"rva": "0x1000"}}),
        pytest.raises(RuntimeError, match="scan offsets"),
    ):
        drill.check_build("C", expected, table, scan, "c")


@pytest.mark.parametrize(
    ("b_get", "c_get", "error"),
    [
        (4224, 4224, None),
        (4224, 4224, "A: scan offsets differ"),
        (4224, 4224, "B: scan offsets differ"),
        (4160, 4160, "B: getter must reuse"),
        (4224, 4160, "C: getter must retain"),
        (4224, 4288, "getter and setter must be distinct"),
    ],
)
def test_previews_chain_only_scratch_tables(tmp_path, b_get, c_get, error):
    getters = {"A": 4160, "B": b_get, "C": c_get}
    for build, field in zip("ABC", (32, 32, 40), strict=True):
        folder = tmp_path / build
        folder.mkdir()
        (folder / "sample.exe").write_bytes(build.encode())
        truth = {
            "health.get": getters[build],
            "health.set": 4224 if build == "A" else 4288,
            "health.value": field,
        }
        (folder / "truth.json").write_text(json.dumps(truth), encoding="utf-8")

    def fake_cli(*args):
        sample = args[args.index("--exe") + 1]
        digest = hashlib.sha256(sample.read_bytes()).hexdigest()
        folder = sample.parent
        offsets = {
            key: hex(value)
            for key, value in json.loads((folder / "truth.json").read_bytes()).items()
        }
        if args[2] == "preview-review":
            previous = args[args.index("--table") + 1]
            table = json.loads(previous.read_bytes())
            assert previous.is_relative_to(tmp_path)
            assert len(table["builds"]) == "ABC".index(folder.name)
            if folder.name == "A":
                assert table == drill.BASELINE
            table["builds"][digest] = {"offsets": offsets}
            table["ids"] = dict.fromkeys(offsets)
            return json.dumps(table).encode()
        if args[2] == "validate":
            assert args[3] == folder / "table.json" and args[3].is_file()
            return b""
        assert args[2] == "scan" and "--json" in args
        table = args[args.index("--table") + 1]
        if table != folder / "table.json":
            assert table == tmp_path / "C" / "table.json"
            assert folder.name in ("A", "B")
            if error == f"{folder.name}: scan offsets differ":
                offsets["health.get"] = offsets["health.set"]
        return json.dumps(
            {
                "exe_sha256": digest,
                "known_build": True,
                "failed": {},
                "resolved": {key: {"rva": value} for key, value in offsets.items()},
            }
        ).encode()

    with patch.object(drill, "run", side_effect=fake_cli) as run:
        if error:
            with pytest.raises(RuntimeError, match=error):
                drill.previews(Path("fablex"), tmp_path)
        else:
            drill.previews(Path("fablex"), tmp_path)
            assert run.call_count == 11
            for call, build in zip(run.call_args_list[-2:], "AB", strict=True):
                assert call.args[call.args.index("--table") + 1] == tmp_path / "C" / "table.json"
                assert call.args[call.args.index("--exe") + 1] == tmp_path / build / "sample.exe"
