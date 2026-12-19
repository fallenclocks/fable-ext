"""Mod Organizer 2 plugin syncing active left-pane priority order to FableExt.

Hooks ``onAboutToRun``, reads active mods in MO2 profile priority order,
validates the payload against the ``schemas/load_order.schema.json`` contract,
and atomically writes ``fablex_load_order.json`` strictly into MO2's active
Overwrite directory (never polluting ``<SteamGameRoot>``).
"""

from __future__ import annotations

import json
import logging
import os
import re
import tempfile
from datetime import UTC, datetime
from pathlib import Path
from typing import Any

import mobase  # type: ignore[import-not-found]

_LOG = logging.getLogger(__name__)

_MOD_ID_RE = re.compile(r"^[a-z0-9][a-z0-9_-]{1,63}$")
_OS_PATH_RE = re.compile(r"^[^\x00\r\n]+$")
_VPATH_RE = re.compile(
    r"^(?:[^./\\:\x00-\x1f\x7f][^/\\:\x00-\x1f\x7f]*"
    r"|\.[^./\\:\x00-\x1f\x7f][^/\\:\x00-\x1f\x7f]*"
    r"|\.\.[^/\\:\x00-\x1f\x7f]+)"
    r"(?:/(?:[^./\\:\x00-\x1f\x7f][^/\\:\x00-\x1f\x7f]*"
    r"|\.[^./\\:\x00-\x1f\x7f][^/\\:\x00-\x1f\x7f]*"
    r"|\.\.[^/\\:\x00-\x1f\x7f]+))*$"
)
_RFC3339_RE = re.compile(
    r"^(?:[0-9]{4}-(?:(?:0[13578]|1[02])-(?:0[1-9]|[12][0-9]|3[01])"
    r"|(?:0[469]|11)-(?:0[1-9]|[12][0-9]|30)"
    r"|02-(?:0[1-9]|1[0-9]|2[0-8]))"
    r"|(?:[0-9]{2}(?:0[48]|[2468][048]|[13579][26])|(?:[02468][048]|[13579][26])00)-02-29)"
    r"[Tt](?:[01][0-9]|2[0-3]):[0-5][0-9]:[0-5][0-9]"
    r"(?:\.[0-9]+)?(?:[Zz]|[+-](?:[01][0-9]|2[0-3]):[0-5][0-9])$"
)

_ALLOWED_TOP_KEYS = frozenset(
    {"schema_version", "generated_by", "generated_at", "profile", "game_root", "mods"}
)
_ALLOWED_ENTRY_KEYS = frozenset(
    {"mod_id", "enabled", "priority", "staging_dir", "real_path", "source_mod_name"}
)


def validate_load_order_payload(payload: dict[str, Any]) -> list[str]:
    """Validate a ``fablex_load_order.json`` dict against ``schemas/load_order.schema.json``."""
    errors: list[str] = []
    if not isinstance(payload, dict):
        return ["Payload must be a JSON object"]

    extra_top = set(payload.keys()) - _ALLOWED_TOP_KEYS
    if extra_top:
        errors.append(f"Unexpected top-level properties: {sorted(extra_top)}")

    for req in ("schema_version", "generated_by", "generated_at", "mods"):
        if req not in payload:
            errors.append(f"Missing required field {req!r}")

    sv = payload.get("schema_version")
    if isinstance(sv, bool) or sv != 1:
        errors.append(f"schema_version must be integer 1, got {sv!r}")

    gen_by = payload.get("generated_by")
    if gen_by not in {"mo2", "cli", "standalone"}:
        errors.append(f"Invalid generated_by {gen_by!r}")

    gen_at = payload.get("generated_at")
    if not isinstance(gen_at, str) or not _RFC3339_RE.match(gen_at):
        errors.append(f"Invalid RFC 3339 generated_at {gen_at!r}")

    if "profile" in payload:
        prof = payload["profile"]
        if not isinstance(prof, str) or not (1 <= len(prof) <= 256):
            errors.append(f"Invalid profile {prof!r}")

    if "game_root" in payload:
        gr = payload["game_root"]
        if not isinstance(gr, str) or not (1 <= len(gr) <= 4096) or not _OS_PATH_RE.match(gr):
            errors.append(f"Invalid game_root {gr!r}")

    mods = payload.get("mods")
    if not isinstance(mods, list):
        errors.append("mods must be a list")
        return errors

    seen_serialized: set[str] = set()
    for idx, entry in enumerate(mods):
        if not isinstance(entry, dict):
            errors.append(f"mods[{idx}] must be an object")
            continue

        extra_entry = set(entry.keys()) - _ALLOWED_ENTRY_KEYS
        if extra_entry:
            errors.append(f"mods[{idx}] unexpected properties: {sorted(extra_entry)}")

        for req_key in ("mod_id", "enabled", "priority"):
            if req_key not in entry:
                errors.append(f"mods[{idx}] missing required field {req_key!r}")

        mod_id = entry.get("mod_id")
        if not isinstance(mod_id, str) or not _MOD_ID_RE.match(mod_id):
            errors.append(f"mods[{idx}].mod_id invalid: {mod_id!r}")

        if not isinstance(entry.get("enabled"), bool):
            errors.append(f"mods[{idx}].enabled must be bool")

        prio = entry.get("priority")
        if isinstance(prio, bool) or not isinstance(prio, int) or prio < 0:
            errors.append(f"mods[{idx}].priority must be integer >= 0, got {prio!r}")

        if "staging_dir" in entry:
            sd = entry["staging_dir"]
            if not isinstance(sd, str) or not (1 <= len(sd) <= 1024) or not _VPATH_RE.match(sd):
                errors.append(f"mods[{idx}].staging_dir invalid vpath: {sd!r}")

        if "real_path" in entry:
            rp = entry["real_path"]
            if not isinstance(rp, str) or not (1 <= len(rp) <= 4096) or not _OS_PATH_RE.match(rp):
                errors.append(f"mods[{idx}].real_path invalid osPath: {rp!r}")

        if "source_mod_name" in entry:
            smn = entry["source_mod_name"]
            if not isinstance(smn, str) or not (1 <= len(smn) <= 256):
                errors.append(f"mods[{idx}].source_mod_name invalid: {smn!r}")

        canonical = json.dumps(entry, sort_keys=True)
        if canonical in seen_serialized:
            errors.append(f"Duplicate load-order entry at mods[{idx}]")
        seen_serialized.add(canonical)

    return errors


def _discover_mod_entries_in_dir(mod_root: Path) -> list[tuple[str, Path, str | None]]:
    """Discover valid ``(mod_id, mod_dir_path, staging_dir)`` entries inside an MO2 mod folder."""
    if not mod_root.is_dir():
        return []

    found: list[tuple[str, Path, str | None]] = []

    try:
        children = sorted(mod_root.iterdir(), key=lambda p: p.name.lower())
    except OSError:
        return []

    for child in children:
        if not child.is_dir():
            continue
        if child.name.startswith("_") or child.name.lower() == "fomod":
            continue
        manifest_path = child / "manifest.json"
        if not manifest_path.is_file():
            continue
        mod_id = _read_valid_mod_id(manifest_path)
        if mod_id is None:
            continue
        staging_dir = child.name if _VPATH_RE.match(child.name) else None
        found.append((mod_id, child, staging_dir))

    if not found:
        direct_manifest = mod_root / "manifest.json"
        if direct_manifest.is_file():
            mod_id = _read_valid_mod_id(direct_manifest)
            if mod_id is not None:
                found.append((mod_id, mod_root, mod_id))

    return found


def _read_valid_mod_id(manifest_path: Path) -> str | None:
    try:
        raw = manifest_path.read_text(encoding="utf-8")
        data = json.loads(raw)
    except (OSError, UnicodeDecodeError, json.JSONDecodeError) as exc:
        _LOG.warning("Skipping corrupt manifest %s: %s", manifest_path, exc)
        return None
    if not isinstance(data, dict):
        return None
    mod_id = data.get("mod_id")
    if isinstance(mod_id, str) and _MOD_ID_RE.match(mod_id):
        return mod_id
    return None


def _atomic_write_json(target_path: Path, payload: dict[str, Any]) -> None:
    target_path.parent.mkdir(parents=True, exist_ok=True)
    serialized = json.dumps(payload, indent=2) + "\n"
    fd, tmp_name = tempfile.mkstemp(
        prefix=".fablex_lo_", suffix=".tmp", dir=str(target_path.parent)
    )
    try:
        with os.fdopen(fd, "w", encoding="utf-8", newline="\n") as handle:
            handle.write(serialized)
        os.replace(tmp_name, target_path)
    except Exception:
        try:
            os.unlink(tmp_name)
        except OSError:
            pass
        raise


def _manifest_nexus_info(manifest_path: Path) -> tuple[int, str] | None:
    """``(nexus_mod_id, version)`` from a manifest, or None when it declares no Nexus ID."""
    try:
        data = json.loads(manifest_path.read_text(encoding="utf-8"))
    except (OSError, UnicodeDecodeError, json.JSONDecodeError):
        return None
    if not isinstance(data, dict):
        return None
    nexus_id = data.get("nexus_mod_id")
    if isinstance(nexus_id, bool) or not isinstance(nexus_id, int) or nexus_id < 1:
        return None
    version = data.get("version")
    return nexus_id, version if isinstance(version, str) else ""


def nexus_info_for_mod_dir(mod_root: Path) -> tuple[int, str] | None:
    """The Nexus ID (and version) an MO2 mod folder's FableExt manifest declares.

    An MO2 mod can hold several FableExt mods; the first one with a ``nexus_mod_id`` wins.
    """
    for _mod_id, mod_dir, _staging in _discover_mod_entries_in_dir(mod_root):
        info = _manifest_nexus_info(mod_dir / "manifest.json")
        if info is not None:
            return info
    return None


def fill_nexus_info(mod: Any, game_nexus_name: str) -> bool:
    """Give a manually installed MO2 mod its Nexus ID from the manifest's ``nexus_mod_id``.

    MO2's own "Check for updates" needs the Nexus ID, game and installed version in the mod's
    meta.ini. Mods installed from Nexus already have them; this only fills a mod whose Nexus ID
    is unset, so it never overrides what MO2 got from Nexus. Returns True when it changed the mod.
    """
    if mod is None or not hasattr(mod, "nexusId") or not hasattr(mod, "setNexusID"):
        return False
    try:
        if mod.isSeparator() or mod.isForeign() or mod.isBackup() or mod.isOverwrite():
            return False
        if int(mod.nexusId()) > 0:
            return False
    except (TypeError, ValueError):
        return False
    info = nexus_info_for_mod_dir(Path(mod.absolutePath()))
    if info is None:
        return False
    nexus_id, version = info
    mod.setNexusID(nexus_id)
    if game_nexus_name and hasattr(mod, "gameName") and not str(mod.gameName()).strip():
        mod.setGameName(game_nexus_name)
    if version and hasattr(mod, "version") and hasattr(mod, "setVersion"):
        current = mod.version()
        if not (hasattr(current, "isValid") and current.isValid()):
            mod.setVersion(mobase.VersionInfo(version))
    return True


class FablexMo2Sync(mobase.IPlugin):  # type: ignore[misc]
    """MO2 ``IPlugin`` writing ``fablex_load_order.json`` into MO2 Overwrite."""

    def __init__(self) -> None:
        super().__init__()
        self._organizer: Any = None

    def init(self, organizer: Any) -> bool:
        """Register the ``onAboutToRun`` hook with MO2's organizer."""
        self._organizer = organizer
        if organizer is not None and hasattr(organizer, "onAboutToRun"):
            organizer.onAboutToRun(self._on_about_to_run)
        if organizer is not None and hasattr(organizer, "modList"):
            mod_list = organizer.modList()
            if hasattr(mod_list, "onModInstalled"):
                mod_list.onModInstalled(self._on_mod_installed)
        if organizer is not None and hasattr(organizer, "onUserInterfaceInitialized"):
            organizer.onUserInterfaceInitialized(lambda _window: self.fill_all_nexus_info())
        return True

    def name(self) -> str:
        return "FableExt Load Order Sync"

    def author(self) -> str:
        return "FableExt Contributors"

    def description(self) -> str:
        return (
            "Exports MO2 left-pane mod priority order to Overwrite/fablex_load_order.json "
            "before launching Fable (2027)."
        )

    def version(self) -> Any:
        return mobase.VersionInfo(0, 1, 0)

    def isActive(self) -> bool:
        if self._organizer is None:
            return False
        managed = self._organizer.managedGame() if hasattr(self._organizer, "managedGame") else None
        if managed is None:
            return True
        short_name = str(managed.gameShortName()).lower() if hasattr(managed, "gameShortName") else ""
        game_name = str(managed.gameName()).lower() if hasattr(managed, "gameName") else ""
        return "fable" in short_name or "fable" in game_name

    def settings(self) -> list[Any]:
        return [
            mobase.PluginSetting(
                "include_real_paths",
                "Record real staging directory paths in fablex_load_order.json for hot-reload",
                True,
            ),
            mobase.PluginSetting(
                "include_disabled_mods",
                "Include unchecked mods with enabled=false in fablex_load_order.json so FableExt keeps their co-save data",
                True,
            ),
            mobase.PluginSetting(
                "fill_nexus_ids",
                "Give manually installed mods their Nexus ID from manifest.json (nexus_mod_id) "
                "so MO2's update check covers them",
                True,
            ),
        ]

    def _get_bool_setting(self, key: str, default: bool) -> bool:
        if self._organizer is None or not hasattr(self._organizer, "pluginSetting"):
            return default
        val = self._organizer.pluginSetting(self.name(), key)
        return val if isinstance(val, bool) else default

    def _game_nexus_name(self) -> str:
        managed = self._organizer.managedGame() if hasattr(self._organizer, "managedGame") else None
        if managed is not None and hasattr(managed, "gameNexusName"):
            return str(managed.gameNexusName()).strip()
        return ""

    def fill_all_nexus_info(self) -> list[str]:
        """Fill Nexus IDs for every mod that lacks one. Returns the names of mods changed."""
        if self._organizer is None or not self.isActive():
            return []
        if not self._get_bool_setting("fill_nexus_ids", True):
            return []
        game = self._game_nexus_name()
        mod_list = self._organizer.modList()
        changed: list[str] = []
        for name in mod_list.allMods():
            mod = mod_list.getMod(name)
            try:
                if fill_nexus_info(mod, game):
                    changed.append(str(name))
            except Exception as exc:  # noqa: BLE001 - one odd mod must not break MO2 start
                _LOG.warning("Could not fill Nexus info for %s: %s", name, exc)
        if changed:
            _LOG.info("Filled Nexus IDs from manifest.json for: %s", ", ".join(changed))
        return changed

    def _on_mod_installed(self, mod: Any) -> None:
        if self._organizer is None or not self.isActive():
            return
        if not self._get_bool_setting("fill_nexus_ids", True):
            return
        try:
            fill_nexus_info(mod, self._game_nexus_name())
        except Exception as exc:  # noqa: BLE001
            _LOG.warning("Could not fill Nexus info: %s", exc)

    def build_load_order_payload(self) -> dict[str, Any]:
        """Collect MO2 active mod priority order and build a schema-valid payload."""
        if self._organizer is None:
            msg = "FablexMo2Sync has not been initialized with an organizer"
            raise RuntimeError(msg)

        include_real_paths = self._get_bool_setting("include_real_paths", True)
        include_disabled = self._get_bool_setting("include_disabled_mods", True)

        mod_list = self._organizer.modList()
        profile = self._organizer.profile() if hasattr(self._organizer, "profile") else None
        ordered_names = list(mod_list.allModsByProfilePriority(profile))

        deduped_entries: dict[str, dict[str, Any]] = {}
        ordered_ids: list[str] = []

        for mod_name in ordered_names:
            mod = mod_list.getMod(mod_name)
            if mod is None:
                continue
            if mod.isSeparator() or mod.isForeign() or mod.isBackup() or mod.isOverwrite():
                continue

            state = mod_list.state(mod_name)
            is_enabled = bool(state & mobase.ModState.ACTIVE)
            if not is_enabled and not include_disabled:
                continue

            mod_root = Path(mod.absolutePath())
            for mod_id, mod_subdir, staging_dir in _discover_mod_entries_in_dir(mod_root):
                entry: dict[str, Any] = {
                    "mod_id": mod_id,
                    "enabled": is_enabled,
                    "priority": 0,
                }
                if staging_dir and _VPATH_RE.match(staging_dir):
                    entry["staging_dir"] = staging_dir
                if include_real_paths:
                    resolved = str(mod_subdir.resolve())
                    if resolved and _OS_PATH_RE.match(resolved):
                        entry["real_path"] = resolved
                display_name = str(mod.name()).strip()
                if display_name:
                    entry["source_mod_name"] = display_name[:256]

                if mod_id in deduped_entries:
                    ordered_ids.remove(mod_id)
                deduped_entries[mod_id] = entry
                ordered_ids.append(mod_id)

        mods_payload: list[dict[str, Any]] = []
        for idx, mod_id in enumerate(ordered_ids):
            item = deduped_entries[mod_id]
            item["priority"] = idx
            mods_payload.append(item)

        payload: dict[str, Any] = {
            "schema_version": 1,
            "generated_by": "mo2",
            "generated_at": datetime.now(UTC).isoformat(timespec="seconds").replace("+00:00", "Z"),
            "mods": mods_payload,
        }

        profile_name = ""
        if profile is not None and hasattr(profile, "name"):
            profile_name = str(profile.name()).strip()
        elif hasattr(self._organizer, "profileName"):
            profile_name = str(self._organizer.profileName()).strip()
        if profile_name:
            payload["profile"] = profile_name[:256]

        managed = self._organizer.managedGame() if hasattr(self._organizer, "managedGame") else None
        if managed is not None and hasattr(managed, "gameDirectory"):
            game_dir = managed.gameDirectory()
            if game_dir is not None:
                raw_game_path = str(game_dir.absolutePath()).strip()
                if raw_game_path and raw_game_path != "." and _OS_PATH_RE.match(raw_game_path):
                    payload["game_root"] = raw_game_path[:4096]

        validation_errors = validate_load_order_payload(payload)
        if validation_errors:
            msg = f"Generated load order failed schema validation: {'; '.join(validation_errors)}"
            raise ValueError(msg)

        return payload

    def sync_load_order(self) -> Path:
        """Generate and atomically write ``Overwrite/fablex_load_order.json``."""
        if self._organizer is None:
            msg = "FablexMo2Sync has not been initialized with an organizer"
            raise RuntimeError(msg)
        payload = self.build_load_order_payload()
        overwrite_dir = Path(self._organizer.overwritePath())
        target_path = overwrite_dir / "fablex_load_order.json"
        _atomic_write_json(target_path, payload)
        return target_path

    def _on_about_to_run(
        self,
        app_name: str = "",
        _working_dir: Any = None,
        _arguments: str = "",
    ) -> bool:
        _ = app_name
        try:
            self.sync_load_order()
        except (OSError, ValueError, RuntimeError) as exc:
            _LOG.error("Failed to sync fablex_load_order.json: %s", exc)
            return False
        return True


def createPlugin() -> mobase.IPlugin:
    """MO2 plugin entrypoint returning the FableExt load-order sync plugin."""
    return FablexMo2Sync()
