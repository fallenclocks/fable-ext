"""Self-contained pure-Python fake ``mobase``/``PyQt6``/``basic_game`` test fixtures."""

from __future__ import annotations

import fnmatch
import sys
import tempfile
import types
from collections.abc import Callable, Iterator, Sequence
from datetime import UTC, datetime
from enum import Enum, IntEnum, IntFlag
from pathlib import Path
from typing import Any, ClassVar

import pytest  # type: ignore[import-not-found]

_MO2_PLUGIN_DIR = Path(__file__).resolve().parents[1]
if str(_MO2_PLUGIN_DIR) not in sys.path:
    sys.path.insert(0, str(_MO2_PLUGIN_DIR))


class QDateTime:
    def __init__(self, dt: datetime | None = None) -> None:
        self._dt = dt if dt is not None else datetime.now(UTC)

    @classmethod
    def currentDateTime(cls) -> QDateTime:
        return cls(datetime.now(UTC))

    @classmethod
    def fromSecsSinceEpoch(cls, secs: float) -> QDateTime:
        return cls(datetime.fromtimestamp(float(secs), tz=UTC))


class QFileInfo:
    def __init__(self, path: str | Path = "") -> None:
        self._path = Path(str(path))

    def absoluteFilePath(self) -> str:
        return str(self._path.resolve()) if str(self._path) else ""

    def filePath(self) -> str:
        return str(self._path)

    def fileName(self) -> str:
        return self._path.name

    def exists(self) -> bool:
        return self._path.exists()


class QDir:
    class Filter(IntFlag):
        Dirs = 0x001
        Files = 0x002
        AllEntries = Dirs | Files

    def __init__(self, path: str | Path = ".") -> None:
        self._path = Path(str(path))

    def absolutePath(self) -> str:
        return str(self._path.resolve())

    def path(self) -> str:
        return str(self._path)

    def filePath(self, name: str) -> str:
        return str(self._path / name)

    def exists(self, name: str | None = None) -> bool:
        target = self._path / name if name is not None else self._path
        return target.exists()

    def entryList(
        self,
        name_filters: Sequence[str] = (),
        filters: Any = None,
    ) -> list[str]:
        if not self._path.is_dir():
            return []
        items = list(self._path.iterdir())
        if filters is not None:
            want_files = bool(int(filters) & int(QDir.Filter.Files))
            want_dirs = bool(int(filters) & int(QDir.Filter.Dirs))
            if want_files and not want_dirs:
                items = [p for p in items if p.is_file()]
            elif want_dirs and not want_files:
                items = [p for p in items if p.is_dir()]
        if name_filters:
            items = [
                p
                for p in items
                if any(fnmatch.fnmatch(p.name.lower(), pat.lower()) for pat in name_filters)
            ]
        return sorted(p.name for p in items)


class QStandardPaths:
    class StandardLocation(IntEnum):
        DocumentsLocation = 1
        HomeLocation = 8

    _base_dir: ClassVar[Path] = Path(tempfile.gettempdir()) / "fablex_unit_stdpaths"

    @classmethod
    def set_base_dir(cls, path: Path) -> None:
        cls._base_dir = path

    @classmethod
    def writableLocation(cls, loc: Any) -> str:
        sub = getattr(loc, "name", str(loc))
        target = cls._base_dir / sub
        target.mkdir(parents=True, exist_ok=True)
        return str(target)


class VersionInfo:
    def __init__(self, *args: Any) -> None:
        self.major = 0
        self.minor = 0
        self.subminor = 0
        if len(args) == 1 and isinstance(args[0], str):
            nums = [int(p) for p in args[0].split("-")[0].split(".") if p.isdigit()]
            if len(nums) >= 1:
                self.major = nums[0]
            if len(nums) >= 2:
                self.minor = nums[1]
            if len(nums) >= 3:
                self.subminor = nums[2]
        else:
            if len(args) >= 1:
                self.major = int(args[0])
            if len(args) >= 2:
                self.minor = int(args[1])
            if len(args) >= 3:
                self.subminor = int(args[2])

    def canonicalString(self) -> str:
        return f"{self.major}.{self.minor}.{self.subminor}"

    def isValid(self) -> bool:
        return (self.major, self.minor, self.subminor) != (0, 0, 0)


class PluginSetting:
    def __init__(self, key: str, description: str, default_value: Any) -> None:
        self.key = key
        self.description = description
        self.default_value = default_value


class ModState(IntFlag):
    EXISTS = 1
    ACTIVE = 2


class LoadOrderMechanism(Enum):
    NONE = 0


class SortMechanism(Enum):
    NONE = 0


class GameFeature:
    pass


class Mapping:
    def __init__(
        self,
        source: str,
        destination: str,
        is_directory: bool,
        create_target: bool = False,
    ) -> None:
        self.source = source
        self.destination = destination
        self.is_directory = is_directory
        self.create_target = create_target


class ExecutableForcedLoadSetting:
    def __init__(self, process: str, library: str) -> None:
        self._process = process
        self._library = library
        self._enabled = True
        self._forced = False

    def withEnabled(self, enabled: bool) -> ExecutableForcedLoadSetting:
        self._enabled = enabled
        return self

    def withForced(self, forced: bool) -> ExecutableForcedLoadSetting:
        self._forced = forced
        return self

    def process(self) -> str:
        return self._process

    def library(self) -> str:
        return self._library

    def enabled(self) -> bool:
        return self._enabled

    def forced(self) -> bool:
        return self._forced


class ExecutableInfo:
    def __init__(self, title: str, binary: QFileInfo) -> None:
        self._title = title
        self._binary = binary
        self._working_directory: QDir | None = None

    def withWorkingDirectory(self, directory: QDir) -> ExecutableInfo:
        self._working_directory = directory
        return self

    def title(self) -> str:
        return self._title

    def binary(self) -> QFileInfo:
        return self._binary


class FileTreeEntry:
    class FileTypes(IntFlag):
        FILE = 0x1
        DIRECTORY = 0x2
        FILE_OR_DIRECTORY = FILE | DIRECTORY

    def __init__(
        self,
        name: str,
        *,
        is_dir: bool = False,
        parent: IFileTree | None = None,
    ) -> None:
        self._name = name
        self._is_dir = is_dir
        self._parent = parent

    def name(self) -> str:
        return self._name

    def isDir(self) -> bool:
        return self._is_dir

    def isFile(self) -> bool:
        return not self._is_dir

    def detach(self) -> bool:
        if self._parent is None:
            return False
        return self._parent.remove(self)


class IFileTree(FileTreeEntry):
    class InsertPolicy(IntEnum):
        FAIL_IF_EXISTS = 0
        REPLACE = 1
        MERGE = 2

    def __init__(self, name: str = "", *, parent: IFileTree | None = None) -> None:
        super().__init__(name, is_dir=True, parent=parent)
        self._children: list[FileTreeEntry] = []

    def __iter__(self) -> Iterator[FileTreeEntry]:
        return iter(list(self._children))

    def __len__(self) -> int:
        return len(self._children)

    def _split_parts(self, path: str) -> list[str]:
        norm = path.replace("\\", "/").strip("/")
        return [p for p in norm.split("/") if p and p != "."]

    def _find_direct(self, name: str) -> FileTreeEntry | None:
        low = name.lower()
        for child in self._children:
            if child._name.lower() == low:
                return child
        return None

    def find(
        self,
        path: str,
        ftype: FileTreeEntry.FileTypes = FileTreeEntry.FileTypes.FILE_OR_DIRECTORY,
    ) -> FileTreeEntry | None:
        parts = self._split_parts(path)
        if not parts:
            return self
        cur: FileTreeEntry = self
        for part in parts:
            if not isinstance(cur, IFileTree):
                return None
            nxt = cur._find_direct(part)
            if nxt is None:
                return None
            cur = nxt
        if ftype == FileTreeEntry.FileTypes.FILE and not cur.isFile():
            return None
        if ftype == FileTreeEntry.FileTypes.DIRECTORY and not cur.isDir():
            return None
        return cur

    def exists(
        self,
        path: str,
        ftype: FileTreeEntry.FileTypes = FileTreeEntry.FileTypes.FILE_OR_DIRECTORY,
    ) -> bool:
        return self.find(path, ftype) is not None

    def addDirectory(self, path: str) -> IFileTree:
        cur: IFileTree = self
        for part in self._split_parts(path):
            existing = cur._find_direct(part)
            if isinstance(existing, IFileTree):
                cur = existing
            elif existing is None:
                sub = IFileTree(part, parent=cur)
                cur._children.append(sub)
                cur = sub
            else:
                msg = f"Cannot create directory {part!r}: file exists"
                raise ValueError(msg)
        return cur

    def addFile(self, path: str) -> FileTreeEntry:
        parts = self._split_parts(path)
        if not parts:
            msg = "File path cannot be empty"
            raise ValueError(msg)
        parent = self.addDirectory("/".join(parts[:-1])) if len(parts) > 1 else self
        fname = parts[-1]
        existing = parent._find_direct(fname)
        if existing is not None:
            return existing
        entry = FileTreeEntry(fname, is_dir=False, parent=parent)
        parent._children.append(entry)
        return entry

    def remove(self, entry: FileTreeEntry | str) -> bool:
        target = self.find(entry) if isinstance(entry, str) else entry
        if target is None or target._parent is None:
            return False
        owner = target._parent
        if target in owner._children:
            owner._children.remove(target)
            target._parent = None
            return True
        return False

    def move(
        self,
        entry: FileTreeEntry,
        path: str = "",
        policy: InsertPolicy = InsertPolicy.FAIL_IF_EXISTS,
    ) -> bool:
        parts = self._split_parts(path)
        if not parts or path.endswith(("/", "\\")):
            dest_dir = self.addDirectory("/".join(parts)) if parts else self
            new_name = entry._name
        else:
            dest_dir = self.addDirectory("/".join(parts[:-1])) if len(parts) > 1 else self
            new_name = parts[-1]

        existing = dest_dir._find_direct(new_name)
        if existing is not None:
            if (
                policy == IFileTree.InsertPolicy.MERGE
                and isinstance(existing, IFileTree)
                and isinstance(entry, IFileTree)
            ):
                for child in list(entry._children):
                    existing.move(child, "", policy)
                entry.detach()
                return True
            if policy == IFileTree.InsertPolicy.REPLACE:
                dest_dir.remove(existing)
            else:
                return False

        entry.detach()
        entry._name = new_name
        entry._parent = dest_dir
        dest_dir._children.append(entry)
        return True


def build_tree(paths: Sequence[str]) -> IFileTree:
    root = IFileTree("")
    for raw in paths:
        norm = raw.replace("\\", "/")
        if norm.endswith("/"):
            root.addDirectory(norm.rstrip("/"))
        else:
            root.addFile(norm)
    return root


class ModDataChecker(GameFeature):
    class CheckReturn(IntEnum):
        INVALID = 0
        FIXABLE = 1
        VALID = 2

    INVALID: ClassVar[CheckReturn] = CheckReturn.INVALID
    FIXABLE: ClassVar[CheckReturn] = CheckReturn.FIXABLE
    VALID: ClassVar[CheckReturn] = CheckReturn.VALID

    def dataLooksValid(self, filetree: IFileTree) -> CheckReturn:
        _ = filetree
        return ModDataChecker.INVALID

    def fix(self, filetree: IFileTree) -> IFileTree | None:
        return filetree


class LocalSavegames(GameFeature):
    def mappings(self, profile_save_dir: QDir) -> list[Mapping]:
        _ = profile_save_dir
        return []

    def prepareProfile(self, profile: Any) -> bool:
        _ = profile
        return False


class ISaveGame:
    def getFilepath(self) -> str:
        return ""

    def allFiles(self) -> list[str]:
        fp = self.getFilepath()
        return [fp] if fp else []


class IPlugin:
    def init(self, organizer: Any) -> bool:
        _ = organizer
        return True

    def name(self) -> str:
        return ""

    def settings(self) -> list[PluginSetting]:
        return []


class IPluginDiagnose:
    def activeProblems(self) -> list[int]:
        return []

    def shortDescription(self, key: int) -> str:
        _ = key
        return ""

    def fullDescription(self, key: int) -> str:
        _ = key
        return ""

    def hasGuidedFix(self, key: int) -> bool:
        _ = key
        return False

    def startGuidedFix(self, key: int) -> None:
        _ = key

    def _invalidate(self) -> None:
        pass

    def invalidate(self) -> None:
        pass


class IPluginGame(IPlugin):
    pass


class BasicGameSaveGame(ISaveGame):
    def __init__(self, filepath: Path | str) -> None:
        self._filepath = Path(str(filepath))

    def getFilepath(self) -> str:
        return str(self._filepath)

    def getName(self) -> str:
        return self._filepath.stem


class BasicLocalSavegames(LocalSavegames):
    def __init__(self, saves_dir: QDir) -> None:
        self._saves_dir = saves_dir

    def mappings(self, profile_save_dir: QDir) -> list[Mapping]:
        return [
            Mapping(
                source=profile_save_dir.absolutePath(),
                destination=self._saves_dir.absolutePath(),
                is_directory=True,
                create_target=True,
            )
        ]

    def prepareProfile(self, profile: Any) -> bool:
        return bool(profile.localSavesEnabled())


class BasicGame(IPluginGame):
    Name: ClassVar[str] = ""
    Author: ClassVar[str] = ""
    Description: ClassVar[str] = ""
    Version: ClassVar[str] = "1.0.0"
    GameName: ClassVar[str] = ""
    GameShortName: ClassVar[str] = ""
    GameNexusName: ClassVar[str] = ""
    GameNexusId: ClassVar[int] = 0
    GameValidShortNames: ClassVar[list[str]] = []
    ValidShortNames: ClassVar[list[str]] = []
    GameBinary: ClassVar[str] = ""
    GameDataPath: ClassVar[str] = ""
    GameSteamId: ClassVar[int | str | list[int | str]] = ""
    GameSaveExtension: ClassVar[str] = "sav"
    GameSavesDirectory: ClassVar[str] = ""
    GameDocumentsDirectory: ClassVar[str] = ""

    def __init__(self) -> None:
        super().__init__()
        self._organizer: Any = None
        self._gamePath: str = ""
        self._features: dict[type[Any], Any] = {}

    def init(self, organizer: Any) -> bool:
        self._organizer = organizer
        return True

    def _register_feature(self, feature: Any) -> None:
        for base in (ModDataChecker, LocalSavegames, GameFeature):
            if isinstance(feature, base):
                self._features[base] = feature
        self._features[type(feature)] = feature
        if self._organizer is not None and hasattr(self._organizer, "gameFeatures"):
            self._organizer.gameFeatures().registerFeature(self, feature)

    def feature(self, feature_type: type[Any]) -> Any | None:
        if feature_type in self._features:
            return self._features[feature_type]
        for obj in self._features.values():
            if isinstance(obj, feature_type):
                return obj
        return None

    def name(self) -> str:
        return self.Name

    def author(self) -> str:
        return self.Author

    def description(self) -> str:
        return self.Description

    def version(self) -> VersionInfo:
        return VersionInfo(self.Version)

    def gameName(self) -> str:
        return self.GameName

    def gameShortName(self) -> str:
        return self.GameShortName

    def gameNexusName(self) -> str:
        return self.GameNexusName or self.GameShortName

    def validShortNames(self) -> list[str]:
        return list(self.GameValidShortNames or self.ValidShortNames)

    def binaryName(self) -> str:
        return self.GameBinary

    def steamAPPId(self) -> str:
        sid = self.GameSteamId
        if isinstance(sid, list):
            return str(sid[0]) if sid else ""
        return str(sid) if sid else ""

    def setGamePath(self, path: str) -> None:
        self._gamePath = str(path)

    def gameDirectory(self) -> QDir:
        return QDir(self._gamePath or ".")

    def documentsDirectory(self) -> QDir:
        if self.GameDocumentsDirectory:
            expanded = (
                self.GameDocumentsDirectory.replace(
                    "%DOCUMENTS%",
                    QStandardPaths.writableLocation(
                        QStandardPaths.StandardLocation.DocumentsLocation
                    ),
                )
                .replace(
                    "%USERPROFILE%",
                    QStandardPaths.writableLocation(
                        QStandardPaths.StandardLocation.HomeLocation
                    ),
                )
                .replace("%GAME_PATH%", self._gamePath or ".")
            )
            return QDir(expanded)
        return QDir(
            QStandardPaths.writableLocation(QStandardPaths.StandardLocation.DocumentsLocation)
        )

    def savesDirectory(self) -> QDir:
        if self.GameSavesDirectory:
            expanded = (
                self.GameSavesDirectory.replace(
                    "%GAME_DOCUMENTS%", self.documentsDirectory().absolutePath()
                )
                .replace(
                    "%DOCUMENTS%",
                    QStandardPaths.writableLocation(
                        QStandardPaths.StandardLocation.DocumentsLocation
                    ),
                )
                .replace("%GAME_PATH%", self._gamePath or ".")
            )
            return QDir(expanded)
        return self.documentsDirectory()


class FakeModInterface:
    def __init__(
        self,
        name: str,
        absolute_path: Path,
        *,
        state: ModState = ModState.EXISTS | ModState.ACTIVE,
        priority: int = 0,
        is_separator: bool = False,
        is_foreign: bool = False,
        is_backup: bool = False,
        is_overwrite: bool = False,
    ) -> None:
        self._name = name
        self._path = absolute_path
        self._state = state
        self._priority = priority
        self._is_separator = is_separator
        self._is_foreign = is_foreign
        self._is_backup = is_backup
        self._is_overwrite = is_overwrite
        self._nexus_id = 0
        self._game_name = ""
        self._version = VersionInfo()

    def name(self) -> str:
        return self._name

    def nexusId(self) -> int:
        return self._nexus_id

    def setNexusID(self, nexus_id: int) -> None:
        self._nexus_id = int(nexus_id)

    def gameName(self) -> str:
        return self._game_name

    def setGameName(self, name: str) -> None:
        self._game_name = name

    def version(self) -> VersionInfo:
        return self._version

    def setVersion(self, version: VersionInfo) -> None:
        self._version = version

    def absolutePath(self) -> str:
        return str(self._path)

    def isSeparator(self) -> bool:
        return self._is_separator

    def isForeign(self) -> bool:
        return self._is_foreign

    def isBackup(self) -> bool:
        return self._is_backup

    def isOverwrite(self) -> bool:
        return self._is_overwrite

    def priority(self) -> int:
        return self._priority


class FakeModList:
    def __init__(self, mods: Sequence[FakeModInterface] = ()) -> None:
        self._mods = {m.name(): m for m in mods}
        self.installed_callbacks: list[Callable[[Any], None]] = []

    def allMods(self) -> list[str]:
        return list(self._mods)

    def onModInstalled(self, callback: Callable[[Any], None]) -> bool:
        self.installed_callbacks.append(callback)
        return True

    def allModsByProfilePriority(self, _profile: Any = None) -> list[str]:
        return [m.name() for m in sorted(self._mods.values(), key=lambda m: m.priority())]

    def getMod(self, name: str) -> FakeModInterface | None:
        return self._mods.get(name)

    def state(self, name: str) -> ModState:
        mod = self._mods.get(name)
        return mod._state if mod is not None else ModState(0)


class FakeProfile:
    def __init__(self, name: str = "Default", *, local_saves: bool = True) -> None:
        self._name = name
        self._local_saves = local_saves

    def name(self) -> str:
        return self._name

    def localSavesEnabled(self) -> bool:
        return self._local_saves


class FakeGameFeatures:
    def __init__(self) -> None:
        self._features: dict[type[Any], Any] = {}

    def registerFeature(self, game_or_feature: Any, feature: Any = None) -> bool:
        actual = feature if feature is not None else game_or_feature
        for base in (ModDataChecker, LocalSavegames, GameFeature):
            if isinstance(actual, base):
                self._features[base] = actual
        self._features[type(actual)] = actual
        return True

    def gameFeature(self, feature_type: type[Any]) -> Any | None:
        if feature_type in self._features:
            return self._features[feature_type]
        for obj in self._features.values():
            if isinstance(obj, feature_type):
                return obj
        return None


class FakeOrganizer:
    def __init__(
        self,
        *,
        game_dir: Path,
        mods_path: Path,
        overwrite_path: Path,
        profile_name: str = "Default",
        managed_game: Any = None,
        mods: Sequence[FakeModInterface] = (),
    ) -> None:
        self._game_dir = game_dir
        self._mods_path = mods_path
        self._overwrite_path = overwrite_path
        self._profile = FakeProfile(name=profile_name)
        self._managed_game = managed_game
        self._mod_list = FakeModList(mods)
        self._game_features = FakeGameFeatures()
        self._settings: dict[tuple[str, str], Any] = {}
        self._defaults: dict[tuple[str, str], Any] = {}
        self._about_to_run_cbs: list[Callable[..., Any]] = []

    def register_defaults(self, plugin: Any) -> None:
        pname = plugin.name()
        for setting in plugin.settings():
            self._defaults[(pname, setting.key)] = setting.default_value

    def set_setting(self, plugin_name: str, key: str, value: Any) -> None:
        self._settings[(plugin_name, key)] = value

    def set_managed_game(self, game: Any) -> None:
        self._managed_game = game

    def managedGame(self) -> Any:
        return self._managed_game

    def modsPath(self) -> str:
        return str(self._mods_path)

    def overwritePath(self) -> str:
        return str(self._overwrite_path)

    def profile(self) -> FakeProfile:
        return self._profile

    def profileName(self) -> str:
        return self._profile.name()

    def modList(self) -> FakeModList:
        return self._mod_list

    def gameFeatures(self) -> FakeGameFeatures:
        return self._game_features

    def pluginSetting(self, plugin_name: str, key: str) -> Any:
        if (plugin_name, key) in self._settings:
            return self._settings[(plugin_name, key)]
        return self._defaults.get((plugin_name, key))

    def onAboutToRun(self, callback: Callable[..., Any]) -> bool:
        self._about_to_run_cbs.append(callback)
        return True

    def trigger_about_to_run(self, app_name: str = "Fable.exe") -> list[bool]:
        results: list[bool] = []
        for cb in self._about_to_run_cbs:
            res = cb(app_name, QDir(self._game_dir), "")
            results.append(True if res is None else bool(res))
        return results


def _install_fake_modules() -> dict[str, types.ModuleType]:
    pyqt6 = types.ModuleType("PyQt6")
    qtcore = types.ModuleType("PyQt6.QtCore")
    qtcore.QDir = QDir  # type: ignore[attr-defined]
    qtcore.QFileInfo = QFileInfo  # type: ignore[attr-defined]
    qtcore.QDateTime = QDateTime  # type: ignore[attr-defined]
    qtcore.QStandardPaths = QStandardPaths  # type: ignore[attr-defined]
    pyqt6.QtCore = qtcore  # type: ignore[attr-defined]

    mobase_mod = types.ModuleType("mobase")
    for name, obj in (
        ("VersionInfo", VersionInfo),
        ("PluginSetting", PluginSetting),
        ("ModState", ModState),
        ("LoadOrderMechanism", LoadOrderMechanism),
        ("SortMechanism", SortMechanism),
        ("GameFeature", GameFeature),
        ("Mapping", Mapping),
        ("ExecutableForcedLoadSetting", ExecutableForcedLoadSetting),
        ("ExecutableInfo", ExecutableInfo),
        ("FileTreeEntry", FileTreeEntry),
        ("IFileTree", IFileTree),
        ("ModDataChecker", ModDataChecker),
        ("LocalSavegames", LocalSavegames),
        ("ISaveGame", ISaveGame),
        ("IPlugin", IPlugin),
        ("IPluginDiagnose", IPluginDiagnose),
        ("IPluginGame", IPluginGame),
    ):
        setattr(mobase_mod, name, obj)

    basic_game_mod = types.ModuleType("basic_game")
    basic_game_mod.BasicGame = BasicGame  # type: ignore[attr-defined]

    basic_features_mod = types.ModuleType("basic_features")
    basic_features_mod.BasicGameSaveGame = BasicGameSaveGame  # type: ignore[attr-defined]
    basic_features_mod.BasicLocalSavegames = BasicLocalSavegames  # type: ignore[attr-defined]

    games_mod = types.ModuleType("games")
    games_mod.basic_game = basic_game_mod  # type: ignore[attr-defined]
    games_mod.basic_features = basic_features_mod  # type: ignore[attr-defined]

    return {
        "PyQt6": pyqt6,
        "PyQt6.QtCore": qtcore,
        "mobase": mobase_mod,
        "basic_game": basic_game_mod,
        "basic_features": basic_features_mod,
        "games": games_mod,
        "games.basic_game": basic_game_mod,
        "games.basic_features": basic_features_mod,
    }


@pytest.fixture
def mo2_env(tmp_path: Path) -> Iterator[dict[str, Any]]:
    """Install fake MO2/PyQt6 modules for each unit test and restore sys.modules."""
    prev_std = QStandardPaths._base_dir
    QStandardPaths.set_base_dir(tmp_path / "_stdpaths")
    shims = _install_fake_modules()
    saved: dict[str, types.ModuleType | None] = {}
    for name, mod in shims.items():
        saved[name] = sys.modules.get(name)
        sys.modules[name] = mod

    for plugin_mod in ("game_fable", "fablex_mo2_sync", "fablex_diagnose"):
        sys.modules.pop(plugin_mod, None)

    try:
        yield {
            "mobase": shims["mobase"],
            "QDir": QDir,
            "build_tree": build_tree,
            "FakeOrganizer": FakeOrganizer,
            "FakeModInterface": FakeModInterface,
            "FakeProfile": FakeProfile,
            "ModState": ModState,
        }
    finally:
        for plugin_mod in ("game_fable", "fablex_mo2_sync", "fablex_diagnose"):
            sys.modules.pop(plugin_mod, None)
        for name, prev in saved.items():
            if prev is None:
                sys.modules.pop(name, None)
            else:
                sys.modules[name] = prev
        QStandardPaths.set_base_dir(prev_std)
