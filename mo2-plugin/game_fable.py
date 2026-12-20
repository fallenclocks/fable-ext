"""Mod Organizer 2 game support plugin for Fable (2027) on Steam.

Targets Steam exclusively, scopes ``dataDirectory`` strictly to
``<SteamGameRoot>/FableExtMods``, normalizes Nexus/FOMOD/runtime archives via
``FableModDataChecker``, offers one-time proxy installation from a chosen runtime ZIP, isolates saves with adjacent
``<save_slot>.fablex`` co-save sidecars (with Steam Cloud ``userdata`` fallback),
and guards USVFS against ``SteamAPI_RestartAppIfNecessary``.
"""

from __future__ import annotations

import hashlib
import html
import logging
import os
import re
import stat
import sys
import tempfile
import zipfile
import zlib
from pathlib import Path
from typing import Any, ClassVar

import mobase  # type: ignore[import-not-found]
from PyQt6.QtCore import QDir, QFileInfo  # type: ignore[import-not-found]

try:
    from games.basic_features import (  # type: ignore[import-not-found]
        BasicGameSaveGame,
        BasicLocalSavegames,
    )
    from games.basic_game import BasicGame  # type: ignore[import-not-found]
except ImportError:
    from basic_features import (  # type: ignore[import-not-found,no-redef]
        BasicGameSaveGame,
        BasicLocalSavegames,
    )
    from basic_game import BasicGame  # type: ignore[import-not-found,no-redef]

_LOG = logging.getLogger(__name__)

_MOD_ID_RE = re.compile(r"^[a-z0-9][a-z0-9_-]{1,63}$")
_VDF_KV_RE = re.compile(r'"((?:\\.|[^"\\])*)"\s+"((?:\\.|[^"\\])*)"')

_DEFAULT_STEAM_APP_ID = "2769570"
_KNOWN_STEAM_APP_IDS: tuple[str, ...] = ("2769570", "1234567")
_SAVE_EXTENSIONS: tuple[str, ...] = ("sav", "fablesave")
_DEFAULT_SAVE_EXTENSIONS_CSV = "sav,fablesave"


def _unescape_vdf_string(raw: str) -> str:
    return raw.replace("\\\\", "\\").replace('\\"', '"')


def parse_libraryfolders_vdf(text: str) -> list[Path]:
    """Parse Steam ``libraryfolders.vdf`` text and return unique library root paths."""
    paths: list[Path] = []
    seen: set[str] = set()
    for match in _VDF_KV_RE.finditer(text):
        key = _unescape_vdf_string(match.group(1)).strip().lower()
        val = _unescape_vdf_string(match.group(2)).strip()
        is_path_key = key in {
            "path",
            "baseinstallfolder_1",
            "baseinstallfolder",
        } and bool(val)
        is_numbered_path = key.isdigit() and ("/" in val or "\\" in val)
        if is_path_key or is_numbered_path:
            normalized = val.replace("\\", "/") if os.name != "nt" else val
            key_norm = normalized.lower()
            if key_norm not in seen:
                seen.add(key_norm)
                paths.append(Path(normalized))
    return paths


def _parse_acf_installdir(acf_text: str) -> str | None:
    for match in _VDF_KV_RE.finditer(acf_text):
        key = _unescape_vdf_string(match.group(1)).strip().lower()
        if key == "installdir":
            val = _unescape_vdf_string(match.group(2)).strip()
            if val:
                return val
    return None


def _windows_registry_steam_paths() -> list[Path]:
    if sys.platform != "win32":
        return []
    try:
        import winreg
    except ImportError:
        return []

    discovered: list[Path] = []
    steam_keys = (
        (winreg.HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Valve\Steam", "InstallPath"),
        (winreg.HKEY_LOCAL_MACHINE, r"SOFTWARE\Valve\Steam", "InstallPath"),
        (winreg.HKEY_CURRENT_USER, r"SOFTWARE\Valve\Steam", "SteamPath"),
    )
    for hive, subkey, value_name in steam_keys:
        try:
            with winreg.OpenKey(hive, subkey) as key_handle:
                val, _ = winreg.QueryValueEx(key_handle, value_name)
                if isinstance(val, str) and val.strip():
                    discovered.append(Path(val.strip()))
        except OSError:
            continue

    for app_id in _KNOWN_STEAM_APP_IDS:
        uninstall_subkey = (
            rf"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Steam App {app_id}"
        )
        for hive in (winreg.HKEY_LOCAL_MACHINE, winreg.HKEY_CURRENT_USER):
            try:
                with winreg.OpenKey(hive, uninstall_subkey) as key_handle:
                    val, _ = winreg.QueryValueEx(key_handle, "InstallLocation")
                    if isinstance(val, str) and val.strip():
                        discovered.append(Path(val.strip()))
            except OSError:
                continue

    return discovered


def _candidate_steam_roots() -> list[Path]:
    candidates: list[Path] = []
    for env_var in ("FABLE_STEAM_DIR", "STEAM_DIR"):
        raw = os.environ.get(env_var, "").strip()
        if raw:
            candidates.append(Path(raw))

    candidates.extend(_windows_registry_steam_paths())

    for prog_env in ("ProgramFiles(x86)", "ProgramFiles"):
        base = os.environ.get(prog_env, "").strip()
        if base:
            candidates.append(Path(base) / "Steam")

    home = os.environ.get("HOME", "").strip()
    if home:
        home_path = Path(home)
        candidates.extend(
            [
                home_path / ".local" / "share" / "Steam",
                home_path / ".steam" / "steam",
                home_path / "SteamLibrary",
            ]
        )

    return candidates


def discover_steam_userdata_saves_dir(app_id: str) -> Path | None:
    """Probe Steam ``userdata/<userid>/<appid>/remote`` when Documents saves do not exist yet."""
    clean_id = app_id.strip()
    if not clean_id:
        return None
    matches: list[Path] = []
    for root in _candidate_steam_roots():
        userdata = root / "userdata"
        if not userdata.is_dir():
            continue
        try:
            user_dirs = sorted(
                (p for p in userdata.iterdir() if p.is_dir() and p.name.isdigit()),
                key=lambda p: p.name,
            )
        except OSError:
            continue
        for user_dir in user_dirs:
            remote = user_dir / clean_id / "remote"
            if remote.is_dir():
                matches.append(remote)
    if not matches:
        return None
    matches.sort(key=lambda p: p.stat().st_mtime if p.exists() else 0.0, reverse=True)
    return matches[0]


def _has_game_binary(directory: Path, binary_name: str = "Fable.exe") -> bool:
    if not directory.is_dir():
        return False
    direct = directory / binary_name
    if direct.is_file():
        return True
    target_lower = binary_name.lower()
    try:
        return any(
            entry.is_file() and entry.name.lower() == target_lower
            for entry in directory.iterdir()
        )
    except OSError:
        return False


def discover_fable_steam_path(
    binary_name: str = "Fable.exe",
    extra_app_ids: tuple[str, ...] = (),
) -> Path | None:
    """Discover Fable (2027) installation root from Steam libraries and registry."""
    checked_roots: set[str] = set()
    library_roots: list[Path] = []
    app_ids = tuple(dict.fromkeys([*extra_app_ids, *_KNOWN_STEAM_APP_IDS]))

    for candidate in _candidate_steam_roots():
        if _has_game_binary(candidate, binary_name):
            return candidate

        for vdf_rel in (
            Path("steamapps/libraryfolders.vdf"),
            Path("config/libraryfolders.vdf"),
        ):
            vdf_path = candidate / vdf_rel
            if vdf_path.is_file():
                try:
                    vdf_text = vdf_path.read_text(encoding="utf-8", errors="replace")
                except OSError:
                    continue
                for lib_path in parse_libraryfolders_vdf(vdf_text):
                    key = str(lib_path).lower()
                    if key not in checked_roots:
                        checked_roots.add(key)
                        library_roots.append(lib_path)

        cand_key = str(candidate).lower()
        if cand_key not in checked_roots:
            checked_roots.add(cand_key)
            library_roots.append(candidate)

    for lib_root in library_roots:
        steamapps = lib_root / "steamapps"
        if not steamapps.is_dir():
            continue

        for app_id in app_ids:
            if not app_id:
                continue
            acf_path = steamapps / f"appmanifest_{app_id}.acf"
            if acf_path.is_file():
                try:
                    install_dir = _parse_acf_installdir(
                        acf_path.read_text(encoding="utf-8", errors="replace")
                    )
                except OSError:
                    install_dir = None
                if install_dir:
                    game_candidate = steamapps / "common" / install_dir
                    if _has_game_binary(game_candidate, binary_name):
                        return game_candidate

        for folder_name in ("Fable", "Fable (2027)", "Fable 2027"):
            game_candidate = steamapps / "common" / folder_name
            if _has_game_binary(game_candidate, binary_name):
                return game_candidate

    return None


def _is_valid_mod_dir(entry: Any) -> bool:
    if not entry.isDir():
        return False
    name = str(entry.name())
    if not _MOD_ID_RE.match(name):
        return False
    for child in entry:
        if child.isFile() and str(child.name()).lower() == "manifest.json":
            return True
    return False


def _is_fomod_dir(entry: Any) -> bool:
    if not entry.isDir():
        return False
    if str(entry.name()).lower() != "fomod":
        return False
    for child in entry:
        if child.isFile() and str(child.name()).lower() in {
            "moduleconfig.xml",
            "info.xml",
        }:
            return True
    return len(list(entry)) > 0


# FableExt's own folders inside FableExtMods/. The runtime zip ships _bin/ and _config/
# (with the bundled _bin/fablex-ids.bundled.json), and the separate ID table zip ships
# _bin/fablex-ids.json, so both install as ordinary MO2 mods. The two table files have
# different names, so they never conflict; FableExt uses the newer one.
# _runtime/ is written by the game at run time and never comes from an archive.
_FRAMEWORK_DIRS: frozenset[str] = frozenset({"_bin", "_config"})


def _is_framework_dir(entry: Any) -> bool:
    return (
        entry.isDir()
        and str(entry.name()).lower() in _FRAMEWORK_DIRS
        and len(list(entry)) > 0
    )


def _tree_has_valid_root_layout(tree: Any) -> bool:
    for entry in tree:
        if _is_fomod_dir(entry) or _is_valid_mod_dir(entry) or _is_framework_dir(entry):
            return True
    return False


def _find_child_ci(tree: Any, target_name: str) -> Any | None:
    low = target_name.lower()
    for entry in tree:
        if str(entry.name()).lower() == low:
            return entry
    return None


class FableModDataChecker(mobase.ModDataChecker):  # type: ignore[misc]
    """Validates and normalizes FableExt mod archives for ``FableExtMods/`` staging."""

    def dataLooksValid(self, filetree: Any) -> Any:
        """Return VALID, FIXABLE, or INVALID for the inspected archive tree."""
        if filetree is None:
            return mobase.ModDataChecker.INVALID

        if _tree_has_valid_root_layout(filetree):
            return mobase.ModDataChecker.VALID

        fable_ext_dir = _find_child_ci(filetree, "FableExtMods")
        if (
            fable_ext_dir is not None
            and fable_ext_dir.isDir()
            and _tree_has_valid_root_layout(fable_ext_dir)
        ):
            return mobase.ModDataChecker.FIXABLE

        top_dirs = [e for e in filetree if e.isDir()]
        top_files = [e for e in filetree if e.isFile()]
        if len(top_dirs) == 1 and not top_files:
            wrapper = top_dirs[0]
            if _tree_has_valid_root_layout(wrapper):
                return mobase.ModDataChecker.FIXABLE
            nested_fext = _find_child_ci(wrapper, "FableExtMods")
            if (
                nested_fext is not None
                and nested_fext.isDir()
                and _tree_has_valid_root_layout(nested_fext)
            ):
                return mobase.ModDataChecker.FIXABLE

        return mobase.ModDataChecker.INVALID

    def fix(self, filetree: Any) -> Any | None:
        """Unwrap ``FableExtMods/<mod_id>/`` or single wrapper directories cleanly."""
        if filetree is None:
            return None

        if _tree_has_valid_root_layout(filetree):
            return filetree

        fable_ext_dir = _find_child_ci(filetree, "FableExtMods")
        if (
            fable_ext_dir is not None
            and fable_ext_dir.isDir()
            and _tree_has_valid_root_layout(fable_ext_dir)
        ):
            self._discard_root_files(filetree, fable_ext_dir)
            self._unwrap_directory(filetree, fable_ext_dir)
            return filetree

        top_dirs = [e for e in filetree if e.isDir()]
        top_files = [e for e in filetree if e.isFile()]
        if len(top_dirs) == 1 and not top_files:
            wrapper = top_dirs[0]
            if _tree_has_valid_root_layout(wrapper):
                self._unwrap_directory(filetree, wrapper)
                return filetree
            nested_fext = _find_child_ci(wrapper, "FableExtMods")
            if (
                nested_fext is not None
                and nested_fext.isDir()
                and _tree_has_valid_root_layout(nested_fext)
            ):
                self._discard_root_files(wrapper, nested_fext)
                self._unwrap_directory(wrapper, nested_fext)
                self._unwrap_directory(filetree, wrapper)
                return filetree

        return None

    @staticmethod
    def _discard_root_files(parent: Any, fable_ext_dir: Any) -> None:
        """Keep game-root files out of virtual mod data, even for runtime archives."""
        for sibling in [e for e in parent if e is not fable_ext_dir]:
            sibling.detach()

    @staticmethod
    def _unwrap_directory(target_parent: Any, wrapper_dir: Any) -> None:
        for child in list(wrapper_dir):
            target_parent.move(child, "", mobase.IFileTree.InsertPolicy.MERGE)
        wrapper_dir.detach()


class FableSaveGame(BasicGameSaveGame):  # type: ignore[misc]
    """Save-game wrapper bundling save-adjacent ``<save_slot>.fablex`` co-save sidecars."""

    def allFiles(self) -> list[str]:
        """Return the native save file plus its matching ``.fablex`` co-save if present."""
        base_files = list(super().allFiles())
        primary = Path(self.getFilepath())
        sidecar = primary.with_suffix(".fablex")
        if sidecar.is_file() and str(sidecar) not in base_files:
            base_files.append(str(sidecar))
        return base_files


class FableLocalSavegames(BasicLocalSavegames):  # type: ignore[misc]
    """Per-profile save isolation mapping profile saves into Fable's save directory."""

    def __init__(self, game: FableGame) -> None:
        super().__init__(game.savesDirectory())
        self._game = game

    def mappings(self, profile_save_dir: Any) -> list[Any]:
        """Map the MO2 profile save folder directly over Fable's native save directory."""
        return [
            mobase.Mapping(
                source=profile_save_dir.absolutePath(),
                destination=self._game.savesDirectory().absolutePath(),
                is_directory=True,
                create_target=True,
            )
        ]


_INSTALL_ONCE = "install_proxy_once"


def _check_local_path(path: Path) -> None:
    """Refuse indirect paths, including junctions on older embedded Python versions."""
    if (
        not path.is_absolute()
        or ".." in path.parts
        or any(":" in part for part in path.parts[1:])
        or path.drive.startswith("\\\\")
    ):
        raise ValueError("Choose a local absolute path without links.")
    for entry in (*reversed(path.parents), path):
        info = entry.lstat()
        if (
            stat.S_ISLNK(info.st_mode)
            or getattr(info, "st_file_attributes", 0)
            & stat.FILE_ATTRIBUTE_REPARSE_POINT
        ):
            raise ValueError(
                "Linked files and folders are unsupported. Install manually."
            )
    if not stat.S_ISREG(path.lstat().st_mode):
        raise ValueError("Choose a regular file.")


def _runtime_proxy(archive: Path) -> bytes:
    """Read only the chosen payload. The bundled checksum checks integrity, not trust."""
    _check_local_path(archive)
    if archive.stat().st_size > 256 * 1024 * 1024:
        raise ValueError("Runtime ZIP is too large. Check your download.")
    with zipfile.ZipFile(archive) as bundle:
        files: dict[str, zipfile.ZipInfo] = {}
        for item in bundle.infolist():
            name = item.filename.replace("\\", "/").casefold().removesuffix("/")
            if (
                name in files
                or ":" in name
                or "\x00" in item.orig_filename
                or any(
                    part in ("", ".", "..") or part.endswith((".", " "))
                    for part in name.split("/")
                )
            ):
                raise ValueError("Ambiguous ZIP entries. Download a fresh runtime ZIP.")
            files[name] = item
        for name in (
            "version.dll",
            "fableextmods/sha256sums.txt",
            "fableextmods/_bin/fablex_core.dll",
            "fableextmods/_bin/fablex.exe",
            "fableextmods/_bin/fablex-ids.bundled.json",
        ):
            member = files.get(name)
            if (
                member is None
                or member.orig_filename.endswith(("/", "\\"))
                or member.external_attr
                & (stat.FILE_ATTRIBUTE_DIRECTORY | stat.FILE_ATTRIBUTE_REPARSE_POINT)
                or member.compress_type
                not in (zipfile.ZIP_STORED, zipfile.ZIP_DEFLATED)
                or not member.file_size
                or stat.S_IFMT(member.external_attr >> 16) not in (0, stat.S_IFREG)
            ):
                raise ValueError("Choose the original FableExt win64-runtime ZIP.")
        proxy = files["version.dll"]
        sums = files["fableextmods/sha256sums.txt"]
        if proxy.file_size > 16 * 1024 * 1024 or sums.file_size > 64 * 1024:
            raise ValueError("Unexpected runtime file size. Check your download.")
        payload = bundle.read(proxy)
        hashes = [
            line.split() for line in bundle.read(sums).decode("utf-8-sig").splitlines()
        ]
        matches = [
            pair for pair in hashes if pair and pair[-1].casefold() == "version.dll"
        ]
        if matches != [[hashlib.sha256(payload).hexdigest(), "version.dll"]]:
            raise ValueError("Proxy checksum mismatch. Download a fresh runtime ZIP.")
        return payload


def _publish_proxy(dest: Path, payload: bytes) -> None:
    """Publish complete bytes without replacing any existing destination, even in a race."""
    staged: Path | None = None
    try:
        with tempfile.NamedTemporaryFile(
            dir=dest.parent, suffix=".tmp", delete=False
        ) as tmp:
            staged = Path(tmp.name)
            tmp.write(payload)
        os.link(staged, dest)
    finally:
        if staged is not None:
            staged.unlink(missing_ok=True)


class FableGame(BasicGame):  # type: ignore[misc]
    """MO2 ``BasicGame`` plugin for Fable (2027) on Steam."""

    Name: ClassVar[str] = "Fable (2027) Support Plugin"
    Author: ClassVar[str] = "FableExt Contributors"
    Description: ClassVar[str] = (
        "Mod Organizer 2 support for Fable (2027) on Steam with FableExtMods "
        "scoping, FableModDataChecker, optional one-time proxy installation, "
        "co-save isolation, and USVFS Steam guard."
    )
    Version: ClassVar[str] = "0.1.0"

    GameName: ClassVar[str] = "Fable (2027)"
    GameShortName: ClassVar[str] = "fable"
    GameNexusName: ClassVar[str] = "fable2027"
    GameNexusId: ClassVar[int] = 0
    GameValidShortNames: ClassVar[list[str]] = ["fable", "fable2027"]
    ValidShortNames: ClassVar[list[str]] = ["fable", "fable2027"]
    GameBinary: ClassVar[str] = "Fable.exe"
    GameDataPath: ClassVar[str] = "FableExtMods"
    GameSteamId: ClassVar[str] = _DEFAULT_STEAM_APP_ID
    GameSaveExtension: ClassVar[str] = "sav"
    GameDocumentsDirectory: ClassVar[str] = "%DOCUMENTS%/My Games/Fable"
    GameSavesDirectory: ClassVar[str] = "%GAME_DOCUMENTS%/Saves"

    def __init__(self) -> None:
        super().__init__()
        self._checker = FableModDataChecker()
        self._local_saves = FableLocalSavegames(self)
        self._register_feature(self._checker)
        self._register_feature(self._local_saves)

    def init(self, organizer: Any) -> bool:
        """Initialize the game plugin, register MO2 features, and install USVFS Steam guard."""
        if not super().init(organizer):
            return False
        self._register_feature(self._checker)
        self._register_feature(self._local_saves)
        if organizer is not None and hasattr(organizer, "onAboutToRun"):
            organizer.onAboutToRun(self._on_about_to_run)
        return True

    def _setting(self, key: str, default: Any = None) -> Any:
        if self._organizer is not None and hasattr(self._organizer, "pluginSetting"):
            val = self._organizer.pluginSetting(self.name(), key)
            if val is not None:
                return val
        return default

    def settings(self) -> list[Any]:
        """Expose launch-day configurable Steam AppID, save path/ext, and one-time proxy installation."""
        return [
            mobase.PluginSetting(
                "ensure_steam_appid_txt",
                "Ensure steam_appid.txt exists before launching Fable.exe under MO2 USVFS",
                True,
            ),
            mobase.PluginSetting(
                _INSTALL_ONCE,
                "Choose a trusted FableExt runtime ZIP on the next Fable launch to install a missing version.dll once",
                False,
            ),
            mobase.PluginSetting(
                "steam_app_id",
                "Override Fable Steam AppID if needed on release day (leave default 2769570)",
                _DEFAULT_STEAM_APP_ID,
            ),
            mobase.PluginSetting(
                "saves_directory",
                "Optional explicit save directory override (empty probes Documents/My Games/Fable/Saves then Steam userdata)",
                "",
            ),
            mobase.PluginSetting(
                "save_extensions",
                "Comma-separated save file extensions recognized by MO2 profile saves",
                _DEFAULT_SAVE_EXTENSIONS_CSV,
            ),
        ]

    def steamAPPId(self) -> str:
        """Return configured ``steam_app_id`` setting or default ``GameSteamId``."""
        override = self._setting("steam_app_id", "")
        if isinstance(override, str) and override.strip():
            return override.strip()
        return super().steamAPPId()

    def savesDirectory(self) -> Any:
        """Resolve explicit ``saves_directory`` setting, Documents saves, or Steam ``userdata`` remote saves."""
        override = self._setting("saves_directory", "")
        if isinstance(override, str) and override.strip():
            expanded = os.path.expandvars(os.path.expanduser(override.strip()))
            return QDir(expanded)

        default_qdir = super().savesDirectory()
        default_path = Path(default_qdir.absolutePath())
        if default_path.is_dir():
            return default_qdir

        steam_remote = discover_steam_userdata_saves_dir(self.steamAPPId())
        if steam_remote is not None:
            return QDir(str(steam_remote))
        return default_qdir

    def _configured_save_extensions(self) -> tuple[str, ...]:
        raw_csv = self._setting("save_extensions", _DEFAULT_SAVE_EXTENSIONS_CSV)
        parsed: list[str] = []
        if isinstance(raw_csv, str):
            for tok in raw_csv.split(","):
                clean = tok.strip().lstrip(".").lower()
                if clean:
                    parsed.append(clean)
        declared_ext = self.GameSaveExtension.lstrip(".").lower()
        return tuple(
            dict.fromkeys(
                [ext for ext in (declared_ext, *parsed, *_SAVE_EXTENSIONS) if ext]
            )
        )

    def detectGame(self) -> None:
        """Locate Fable (2027) via Steam registry entries and libraryfolders.vdf."""
        if self._gamePath and self.looksValid(QDir(self._gamePath)):
            return
        discovered = discover_fable_steam_path(self.binaryName(), (self.steamAPPId(),))
        if discovered is not None:
            self.setGamePath(str(discovered))

    def looksValid(self, directory: Any) -> bool:
        """Return True if ``directory`` contains ``Fable.exe``."""
        if directory is None:
            return False
        return _has_game_binary(Path(directory.absolutePath()), self.binaryName())

    def dataDirectory(self) -> Any:
        """Return ``<SteamGameRoot>/FableExtMods`` strictly scoped away from game root."""
        base = Path(self._gamePath) if self._gamePath else Path(".")
        return QDir(str(base / "FableExtMods"))

    def executableForcedLoads(self) -> list[Any]:
        """Never ask MO2 to load a DLL based solely on its filename."""
        return []

    def executables(self) -> list[Any]:
        """Return default launch configurations for Fable (2027)."""
        game_dir = self.gameDirectory()
        return [
            mobase.ExecutableInfo(
                self.gameName(),
                QFileInfo(game_dir.filePath(self.binaryName())),
            ).withWorkingDirectory(game_dir),
        ]

    def listSaves(self, folder: Any) -> list[Any]:
        """List native Fable saves in ``folder`` bundled with ``<stem>.fablex`` sidecars."""
        if folder is None:
            return []
        root = Path(folder.absolutePath())
        if not root.is_dir():
            return []

        allowed_exts = self._configured_save_extensions()
        saves: list[Any] = []
        for item in sorted(root.iterdir(), key=lambda p: p.name.lower()):
            if not item.is_file():
                continue
            ext = item.suffix.lstrip(".").lower()
            if ext in allowed_exts:
                saves.append(FableSaveGame(item))
        return saves

    def _install_proxy_once(self) -> bool:
        """Consume the request before any dialog. Cancel or failure cancels this launch."""
        try:
            self._organizer.setPluginSetting(self.name(), _INSTALL_ONCE, False)
            reset = self._setting(_INSTALL_ONCE) is False
        except (OSError, ValueError, RuntimeError, AttributeError, TypeError):
            reset = False

        try:
            from PyQt6.QtWidgets import QFileDialog, QMessageBox  # type: ignore[import-not-found]
        except ImportError:
            _LOG.warning(
                "Proxy setup needs MO2 dialogs. Turn off install_proxy_once in Settings > Plugins. "
                "If neither version.dll nor winhttp.dll exists next to Fable.exe, "
                "copy version.dll there from your verified runtime ZIP and relaunch."
            )
            return False

        try:
            if not reset:
                raise ValueError(
                    "Could not reset the one-time setting. Turn off install_proxy_once in Settings > Plugins and install manually."
                )
            root = Path(self._gamePath)
            _check_local_path(root / self.binaryName())
            dest = root / "version.dll"
            if os.path.lexists(dest) or os.path.lexists(root / "winhttp.dll"):
                raise ValueError(
                    "A proxy already exists. Check version.dll and winhttp.dll in the game folder. "
                    "Back up your previous FableExt proxy before updating. Leave unfamiliar files alone."
                )
            filename, _ = QFileDialog.getOpenFileName(
                None,
                "Choose a trusted FableExt runtime ZIP",
                "",
                "Runtime archives (*.zip)",
            )
            if not filename:
                return False
            archive = Path(filename)
            payload = _runtime_proxy(archive)
            answer = QMessageBox.question(
                None,
                "Install FableExt proxy?",
                f"Copy version.dll from <b>{html.escape(str(archive))}</b> to "
                f"<b>{html.escape(str(dest))}</b>?<br><br>"
                "Only accept if you verified this download and enabled the same runtime in MO2. "
                "This file affects all profiles and stays installed until removed manually.",
                QMessageBox.StandardButton.Yes | QMessageBox.StandardButton.No,
                QMessageBox.StandardButton.No,
            )
            if answer != QMessageBox.StandardButton.Yes:
                return False
            _check_local_path(root / self.binaryName())
            if os.path.lexists(root / "winhttp.dll"):
                raise ValueError("A winhttp.dll proxy appeared. Check the game folder.")
            _publish_proxy(dest, payload)
            return True
        except (
            OSError,
            ValueError,
            RuntimeError,
            AttributeError,
            TypeError,
            EOFError,
            zipfile.BadZipFile,
            zlib.error,
        ) as exc:
            QMessageBox.warning(None, "FableExt setup stopped", html.escape(str(exc)))
            return False

    def _on_about_to_run(
        self,
        app_name: str,
        _working_dir: Any = None,
        _arguments: str = "",
    ) -> bool:
        """Handle explicit setup requests and guard against ``SteamAPI_RestartAppIfNecessary``."""
        exe_name = Path(str(app_name)).name.lower()
        if exe_name != self.binaryName().lower():
            return True

        # The retired auto_deploy_proxy_dll setting never authorizes a copy.
        if self._setting(_INSTALL_ONCE) is True and not self._install_proxy_once():
            return False

        app_id = self.steamAPPId().strip() or _DEFAULT_STEAM_APP_ID
        os.environ.setdefault("SteamAppId", app_id)
        os.environ.setdefault("SteamGameId", app_id)

        ensure_txt = self._setting("ensure_steam_appid_txt", True)
        if not isinstance(ensure_txt, bool):
            ensure_txt = True
        if self._gamePath and ensure_txt:
            game_root = Path(self._gamePath)
            try:
                _check_local_path(game_root / self.binaryName())
                with (game_root / "steam_appid.txt").open(
                    "x", encoding="utf-8"
                ) as stream:
                    stream.write(f"{app_id}\n")
            except FileExistsError:
                pass
            except (OSError, ValueError) as exc:
                _LOG.warning("Could not write steam_appid.txt guard: %s", exc)
        return True


def createPlugin() -> mobase.IPlugin:
    """MO2 plugin entrypoint returning the Fable (2027) game plugin."""
    return FableGame()
