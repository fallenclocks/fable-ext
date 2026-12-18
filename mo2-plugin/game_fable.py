"""Mod Organizer 2 game support plugin for Fable (2027) on Steam.

Targets Steam exclusively, scopes ``dataDirectory`` strictly to
``<SteamGameRoot>/FableExtMods``, normalizes Nexus/FOMOD/runtime archives via
``FableModDataChecker``, auto-deploys ``version.dll`` from installed FableExt
runtime mods to ``<SteamGameRoot>/version.dll``, isolates saves with adjacent
``<save_slot>.fablex`` co-save sidecars (with Steam Cloud ``userdata`` fallback),
and guards USVFS against ``SteamAPI_RestartAppIfNecessary``.
"""

from __future__ import annotations

import logging
import os
import re
import shutil
import sys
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
        is_path_key = key in {"path", "baseinstallfolder_1", "baseinstallfolder"} and bool(val)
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
        uninstall_subkey = rf"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Steam App {app_id}"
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

        for vdf_rel in (Path("steamapps/libraryfolders.vdf"), Path("config/libraryfolders.vdf")):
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
        if child.isFile() and str(child.name()).lower() in {"moduleconfig.xml", "info.xml"}:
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
            self._stash_proxy_and_clean_siblings(filetree, fable_ext_dir)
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
                self._stash_proxy_and_clean_siblings(wrapper, nested_fext)
                self._unwrap_directory(wrapper, nested_fext)
                self._unwrap_directory(filetree, wrapper)
                return filetree

        return None

    @staticmethod
    def _stash_proxy_and_clean_siblings(parent: Any, fable_ext_dir: Any) -> None:
        """Stash top-level ``version.dll`` into ``_bin/version.dll`` for auto-deploy on launch,
        and detach root-only docs/fallbacks so they do not pollute ``FableExtMods/``."""
        bin_dir = _find_child_ci(fable_ext_dir, "_bin")
        for sibling in [e for e in parent if e is not fable_ext_dir]:
            if (
                sibling.isFile()
                and str(sibling.name()).lower() == "version.dll"
                and bin_dir is not None
                and bin_dir.isDir()
            ):
                bin_dir.move(sibling, "version.dll", mobase.IFileTree.InsertPolicy.REPLACE)
            else:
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


class FableGame(BasicGame):  # type: ignore[misc]
    """MO2 ``BasicGame`` plugin for Fable (2027) on Steam."""

    Name: ClassVar[str] = "Fable (2027) Support Plugin"
    Author: ClassVar[str] = "FableExt Contributors"
    Description: ClassVar[str] = (
        "Mod Organizer 2 support for Fable (2027) on Steam with FableExtMods "
        "scoping, FableModDataChecker, zero-step version.dll deployment, "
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
        """Expose launch-day configurable Steam AppID, save path/ext, and proxy auto-deploy."""
        return [
            mobase.PluginSetting(
                "ensure_steam_appid_txt",
                "Ensure steam_appid.txt exists before launching Fable.exe under MO2 USVFS",
                True,
            ),
            mobase.PluginSetting(
                "auto_deploy_proxy_dll",
                "Automatically copy version.dll from installed FableExt runtime mod into game root before launch",
                True,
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
        return tuple(dict.fromkeys([ext for ext in (declared_ext, *parsed, *_SAVE_EXTENSIONS) if ext]))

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
        """Force-load ``version.dll`` (``fablex-proxy``) when launching ``Fable.exe``."""
        return [
            mobase.ExecutableForcedLoadSetting(self.binaryName(), "version.dll")
            .withEnabled(True)
            .withForced(True),
        ]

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

    def _find_staged_proxy_dll(self, game_root: Path) -> Path | None:
        """Locate ``version.dll`` from the highest-priority active MO2 mod or ``FableExtMods/_bin``."""
        candidates: list[Path] = []
        if self._organizer is not None and hasattr(self._organizer, "modList"):
            mod_list = self._organizer.modList()
            if mod_list is not None and hasattr(mod_list, "allModsByProfilePriority"):
                active_flag = getattr(getattr(mobase, "ModState", None), "ACTIVE", 2)
                for mod_name in reversed(list(mod_list.allModsByProfilePriority())):
                    state = mod_list.state(mod_name)
                    if not (int(state) & int(active_flag)):
                        continue
                    mod_obj = mod_list.getMod(mod_name)
                    if mod_obj is None:
                        continue
                    mod_dir = Path(mod_obj.absolutePath())
                    for rel in (Path("_bin/version.dll"), Path("version.dll")):
                        cand = mod_dir / rel
                        if cand.is_file():
                            candidates.append(cand)
        direct_bin = game_root / "FableExtMods" / "_bin" / "version.dll"
        if direct_bin.is_file():
            candidates.append(direct_bin)
        return candidates[0] if candidates else None

    def _sync_proxy_dll_to_game_root(self, game_root: Path) -> None:
        """Copy ``version.dll`` into ``<SteamGameRoot>/version.dll`` when missing or updated."""
        src = self._find_staged_proxy_dll(game_root)
        if src is None:
            return
        dst = game_root / "version.dll"
        try:
            if dst.is_file() and dst.read_bytes() == src.read_bytes():
                return
            shutil.copy2(src, dst)
        except OSError as exc:
            _LOG.warning("Could not auto-deploy version.dll to %s: %s", dst, exc)

    def _on_about_to_run(
        self,
        app_name: str,
        _working_dir: Any = None,
        _arguments: str = "",
    ) -> bool:
        """Auto-deploy ``version.dll`` and guard against ``SteamAPI_RestartAppIfNecessary``."""
        exe_name = Path(str(app_name)).name.lower()
        if exe_name and exe_name != self.binaryName().lower():
            return True

        app_id = self.steamAPPId().strip() or _DEFAULT_STEAM_APP_ID
        os.environ.setdefault("SteamAppId", app_id)
        os.environ.setdefault("SteamGameId", app_id)

        ensure_txt = self._setting("ensure_steam_appid_txt", True)
        if not isinstance(ensure_txt, bool):
            ensure_txt = True
        auto_proxy = self._setting("auto_deploy_proxy_dll", True)
        if not isinstance(auto_proxy, bool):
            auto_proxy = True

        if self._gamePath:
            game_root = Path(self._gamePath)
            if game_root.is_dir():
                if auto_proxy:
                    self._sync_proxy_dll_to_game_root(game_root)
                if ensure_txt:
                    appid_file = game_root / "steam_appid.txt"
                    if not appid_file.exists():
                        try:
                            appid_file.write_text(f"{app_id}\n", encoding="utf-8")
                        except OSError as exc:
                            _LOG.warning("Could not write steam_appid.txt guard: %s", exc)
        return True


def createPlugin() -> mobase.IPlugin:
    """MO2 plugin entrypoint returning the Fable (2027) game plugin."""
    return FableGame()
