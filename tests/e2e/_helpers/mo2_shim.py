"""Opaque-box pure-Python shims for MO2 ``mobase`` (v2.4/v2.5), ``PyQt6``, and ``basic_game``.

Installs clean in-memory module shims into ``sys.modules`` via
``Mo2ShimEnvironment`` so ``mo2-plugin/game_fable.py``,
``mo2-plugin/fablex_mo2_sync.py``, and ``mo2-plugin/fablex_diagnose.py`` can be
imported and driven strictly through their public MO2 plugin entrypoints
(``createPlugin()`` / ``createPlugins()``) with zero external pip dependencies.
"""

from __future__ import annotations

import fnmatch
import importlib.util
import sys
import tempfile
import types
from collections.abc import Callable, Iterator, Sequence
from datetime import UTC, datetime
from enum import Enum, IntEnum, IntFlag
from pathlib import Path
from typing import Any, ClassVar, Self

# ---------------------------------------------------------------------------
# PyQt6 minimal public API shim
# ---------------------------------------------------------------------------


class QDateTime:
    """Minimal Qt6 ``QDateTime`` shim."""

    def __init__(self, dt: datetime | None = None) -> None:
        self._dt = dt if dt is not None else datetime.now(UTC)

    @classmethod
    def currentDateTime(cls) -> QDateTime:
        return cls(datetime.now(UTC))

    @classmethod
    def fromSecsSinceEpoch(cls, secs: float) -> QDateTime:
        return cls(datetime.fromtimestamp(float(secs), tz=UTC))

    def toSecsSinceEpoch(self) -> int:
        return int(self._dt.timestamp())

    def toString(self, fmt: str = "") -> str:
        _ = fmt
        return self._dt.isoformat()


class QFileInfo:
    """Minimal Qt6 ``QFileInfo`` shim backed by ``pathlib.Path``."""

    def __init__(self, path: str | Path = "") -> None:
        self._path = Path(str(path))

    def absoluteFilePath(self) -> str:
        return str(self._path.resolve()) if str(self._path) else ""

    def filePath(self) -> str:
        return str(self._path)

    def fileName(self) -> str:
        return self._path.name

    def baseName(self) -> str:
        name = self._path.name
        return name.split(".", 1)[0] if "." in name else name

    def completeBaseName(self) -> str:
        return self._path.stem

    def suffix(self) -> str:
        return self._path.suffix.lstrip(".")

    def completeSuffix(self) -> str:
        name = self._path.name
        return name.split(".", 1)[1] if "." in name else ""

    def absolutePath(self) -> str:
        return str(self._path.parent.resolve())

    def dir(self) -> QDir:
        return QDir(str(self._path.parent))

    def exists(self) -> bool:
        return self._path.exists()

    def isDir(self) -> bool:
        return self._path.is_dir()

    def isFile(self) -> bool:
        return self._path.is_file()

    def lastModified(self) -> QDateTime:
        if self._path.exists():
            return QDateTime.fromSecsSinceEpoch(self._path.stat().st_mtime)
        return QDateTime.currentDateTime()

    def __str__(self) -> str:
        return str(self._path)


class QDir:
    """Minimal Qt6 ``QDir`` shim backed by ``pathlib.Path``."""

    class Filter(IntFlag):
        Dirs = 0x001
        Files = 0x002
        Drives = 0x004
        AllEntries = Dirs | Files | Drives
        NoDotAndDotDot = 0x2000 | 0x4000

    class SortFlag(IntFlag):
        Name = 0x00
        Time = 0x01
        Size = 0x02
        Unsorted = 0x03
        Reversed = 0x08

    def __init__(self, path: str | Path = ".") -> None:
        self._path = Path(str(path))

    def absolutePath(self) -> str:
        return str(self._path.resolve())

    def path(self) -> str:
        return str(self._path)

    def dirName(self) -> str:
        return self._path.name

    def filePath(self, name: str) -> str:
        return str(self._path / name)

    def absoluteFilePath(self, name: str) -> str:
        return str((self._path / name).resolve())

    def exists(self, name: str | None = None) -> bool:
        target = self._path / name if name is not None else self._path
        return target.exists()

    def mkpath(self, sub: str = ".") -> bool:
        target = self._path / sub if sub and sub != "." else self._path
        target.mkdir(parents=True, exist_ok=True)
        return True

    def entryList(
        self,
        nameFilters: Sequence[str] | Any = (),
        filters: Any = None,
        sort: Any = None,
    ) -> list[str]:
        return [info.fileName() for info in self.entryInfoList(nameFilters, filters, sort)]

    def entryInfoList(
        self,
        nameFilters: Sequence[str] | Any = (),
        filters: Any = None,
        sort: Any = None,
    ) -> list[QFileInfo]:
        # Handle Qt overload entryInfoList(filters, sort)
        patterns: list[str] = []
        if isinstance(nameFilters, (list, tuple)):
            patterns = [str(p) for p in nameFilters]
        elif isinstance(nameFilters, (int, QDir.Filter)):
            sort = filters
            filters = nameFilters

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

        if patterns:
            matched: list[Path] = []
            for p in items:
                if any(fnmatch.fnmatch(p.name.lower(), pat.lower()) for pat in patterns):
                    matched.append(p)
            items = matched

        if sort is None:
            items.sort(key=lambda p: p.name.lower())
        else:
            sort_mode = int(sort) & 0x03
            if sort_mode == int(QDir.SortFlag.Time):
                items.sort(key=lambda p: p.stat().st_mtime if p.exists() else 0.0, reverse=True)
            elif sort_mode == int(QDir.SortFlag.Size):
                items.sort(key=lambda p: p.stat().st_size if p.exists() else 0, reverse=True)
            elif sort_mode == int(QDir.SortFlag.Name):
                items.sort(key=lambda p: p.name.lower())
            if (int(sort) & int(QDir.SortFlag.Reversed)) and sort_mode != int(
                QDir.SortFlag.Unsorted
            ):
                items.reverse()

        return [QFileInfo(p) for p in items]

    def __str__(self) -> str:
        return str(self._path)


class QStandardPaths:
    """Minimal Qt6 ``QStandardPaths`` shim with test-controlled writable base dir."""

    class StandardLocation(IntEnum):
        DesktopLocation = 0
        DocumentsLocation = 1
        HomeLocation = 8
        AppLocalDataLocation = 9
        GenericDataLocation = 11
        AppDataLocation = 17

    _base_dir: ClassVar[Path] = Path(tempfile.gettempdir()) / "fablex_qt_stdpaths"

    @classmethod
    def set_base_dir(cls, path: Path) -> None:
        cls._base_dir = path

    @classmethod
    def writableLocation(cls, loc: Any) -> str:
        sub = getattr(loc, "name", str(loc))
        target = cls._base_dir / sub
        target.mkdir(parents=True, exist_ok=True)
        return str(target)


class QIcon:
    def __init__(self, path: str = "") -> None:
        self.path = path


class QPixmap:
    def __init__(self, path: str = "") -> None:
        self.path = path


class QWidget:
    def __init__(self, parent: Any = None) -> None:
        self.parent = parent


class QMessageBox:
    class StandardButton(IntFlag):
        Ok = 0x00000400
        Cancel = 0x00400000
        Yes = 0x00004000
        No = 0x00010000

    @staticmethod
    def information(*_args: Any, **_kwargs: Any) -> int:
        return int(QMessageBox.StandardButton.Ok)

    @staticmethod
    def warning(*_args: Any, **_kwargs: Any) -> int:
        return int(QMessageBox.StandardButton.Ok)

    @staticmethod
    def critical(*_args: Any, **_kwargs: Any) -> int:
        return int(QMessageBox.StandardButton.Ok)

    @staticmethod
    def question(*_args: Any, **_kwargs: Any) -> int:
        return int(QMessageBox.StandardButton.Yes)


# ---------------------------------------------------------------------------
# MO2 mobase public API shim (v2.4 & v2.5 compatible)
# ---------------------------------------------------------------------------


class ReleaseType(IntEnum):
    PREALPHA = 0
    ALPHA = 1
    BETA = 2
    CANDIDATE = 3
    FINAL = 4


class VersionInfo:
    """MO2 ``mobase.VersionInfo`` supporting positional ints or version strings."""

    ReleaseType = ReleaseType

    def __init__(self, *args: Any) -> None:
        self.major = 0
        self.minor = 0
        self.subminor = 0
        self.subsubminor = 0
        self.release_type = ReleaseType.FINAL

        if len(args) == 1 and isinstance(args[0], str):
            parts = args[0].split("-")[0].split(".")
            nums = [int(p) for p in parts if p.isdigit()]
            if len(nums) >= 1:
                self.major = nums[0]
            if len(nums) >= 2:
                self.minor = nums[1]
            if len(nums) >= 3:
                self.subminor = nums[2]
            if len(nums) >= 4:
                self.subsubminor = nums[3]
        else:
            if len(args) >= 1:
                self.major = int(args[0])
            if len(args) >= 2:
                self.minor = int(args[1])
            if len(args) >= 3:
                self.subminor = int(args[2])
            if len(args) >= 4:
                if isinstance(args[3], ReleaseType):
                    self.release_type = args[3]
                else:
                    self.subsubminor = int(args[3])
            if len(args) >= 5 and isinstance(args[4], ReleaseType):
                self.release_type = args[4]

    def canonicalString(self) -> str:
        return f"{self.major}.{self.minor}.{self.subminor}"

    def displayString(self) -> str:
        return self.canonicalString()

    def __str__(self) -> str:
        return self.canonicalString()


class PluginSetting:
    """MO2 ``mobase.PluginSetting`` descriptor."""

    def __init__(self, key: str, description: str, default_value: Any) -> None:
        self.key = key
        self.description = description
        self.default_value = default_value


class ModState(IntFlag):
    EXISTS = 1
    ACTIVE = 2
    ESSENTIAL = 4
    EMPTY = 8
    ENDORSED = 16
    VALID = 32
    ALTERNATE = 64


class LoadOrderMechanism(Enum):
    NONE = 0
    FILE_TIME = 1
    PLUGINS_TXT = 2


class SortMechanism(Enum):
    NONE = 0
    MLOX = 1
    BOSS = 2
    LOOT = 3


class ProfileSetting(IntFlag):
    MODS = 1
    CONFIGURATION = 2
    SAVEGAMES = 4
    PREFER_DEFAULTS = 8


class GameFeature:
    """Marker base class for MO2 v2.5 game features."""


class SaveGameInfo(GameFeature):
    pass


class UnmanagedMods(GameFeature):
    pass


class Mapping:
    """MO2 ``mobase.Mapping`` supporting both positional and keyword construction."""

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
    """MO2 forced DLL load setting."""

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
    """MO2 game executable descriptor."""

    def __init__(self, title: str, binary: QFileInfo) -> None:
        self._title = title
        self._binary = binary
        self._arguments: list[str] = []
        self._working_directory: QDir | None = None
        self._custom = False

    def withArgument(self, arg: str) -> ExecutableInfo:
        self._arguments.append(arg)
        return self

    def withWorkingDirectory(self, directory: QDir) -> ExecutableInfo:
        self._working_directory = directory
        return self

    def asCustom(self) -> ExecutableInfo:
        self._custom = True
        return self

    def title(self) -> str:
        return self._title

    def binary(self) -> QFileInfo:
        return self._binary


class FileTreeEntry:
    """In-memory file or directory entry inside MO2's ``IFileTree``."""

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

    def suffix(self) -> str:
        if self._is_dir or "." not in self._name:
            return ""
        return self._name.rsplit(".", 1)[1]

    def hasSuffix(self, *exts: str) -> bool:
        if self._is_dir:
            return False
        lower_suf = self.suffix().lower()
        normalized: list[str] = []
        for ext in exts:
            if isinstance(ext, (list, tuple, set)):
                normalized.extend(str(e).lstrip(".").lower() for e in ext)
            else:
                normalized.append(str(ext).lstrip(".").lower())
        return lower_suf in normalized

    def parent(self) -> IFileTree | None:
        return self._parent

    def path(self, sep: str = "/") -> str:
        parts: list[str] = []
        cur: FileTreeEntry | None = self
        while cur is not None and cur._parent is not None:
            parts.append(cur._name)
            cur = cur._parent
        parts.reverse()
        return sep.join(parts)

    def pathFrom(self, root: IFileTree, sep: str = "/") -> str:
        if self is root:
            return ""
        parts: list[str] = []
        cur: FileTreeEntry | None = self
        while cur is not None and cur is not root:
            if cur._parent is not None:
                parts.append(cur._name)
            cur = cur._parent
        if cur is not root:
            return ""
        parts.reverse()
        return sep.join(parts)

    def detach(self) -> bool:
        if self._parent is None:
            return False
        return self._parent.remove(self)


class IFileTree(FileTreeEntry):
    """Real in-memory hierarchical case-insensitive MO2 ``IFileTree``."""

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

    def __contains__(self, item: str | FileTreeEntry) -> bool:
        if isinstance(item, str):
            return self.exists(item)
        return item in self._children

    def __getitem__(self, key: int | str) -> FileTreeEntry:
        if isinstance(key, int):
            return self._children[key]
        found = self.find(key)
        if found is None:
            raise KeyError(key)
        return found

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
        self, path: str, ftype: FileTreeEntry.FileTypes = FileTreeEntry.FileTypes.FILE_OR_DIRECTORY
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
        self, path: str, ftype: FileTreeEntry.FileTypes = FileTreeEntry.FileTypes.FILE_OR_DIRECTORY
    ) -> bool:
        return self.find(path, ftype) is not None

    def addDirectory(self, path: str) -> IFileTree:
        parts = self._split_parts(path)
        cur: IFileTree = self
        for part in parts:
            existing = cur._find_direct(part)
            if isinstance(existing, IFileTree):
                cur = existing
            elif existing is None:
                sub = IFileTree(part, parent=cur)
                cur._children.append(sub)
                cur = sub
            else:
                msg = f"Cannot create directory {part!r}: file already exists"
                raise ValueError(msg)
        return cur

    def addFile(self, path: str, replace_if_exists: bool = False) -> FileTreeEntry:
        parts = self._split_parts(path)
        if not parts:
            msg = "File path cannot be empty"
            raise ValueError(msg)
        parent = self.addDirectory("/".join(parts[:-1])) if len(parts) > 1 else self
        fname = parts[-1]
        existing = parent._find_direct(fname)
        if existing is not None:
            if not replace_if_exists:
                return existing
            parent.remove(existing)
        entry = FileTreeEntry(fname, is_dir=False, parent=parent)
        parent._children.append(entry)
        return entry

    def remove(self, entry: FileTreeEntry | str) -> bool:
        target = self.find(entry) if isinstance(entry, str) else entry
        if target is None:
            return False
        owner = target._parent
        if owner is None:
            return False
        if target in owner._children:
            owner._children.remove(target)
            target._parent = None
            return True
        return False

    def clear(self) -> bool:
        for child in list(self._children):
            child._parent = None
        self._children.clear()
        return True

    def _is_ancestor_or_self(self, candidate: FileTreeEntry) -> bool:
        cur: FileTreeEntry | None = self
        while cur is not None:
            if cur is candidate:
                return True
            cur = cur._parent
        return False

    def insert(
        self,
        entry: FileTreeEntry,
        policy: InsertPolicy = InsertPolicy.FAIL_IF_EXISTS,
    ) -> bool:
        if self._is_ancestor_or_self(entry):
            return False
        existing = self._find_direct(entry._name)
        if existing is entry:
            return True
        if existing is not None:
            if (
                policy == IFileTree.InsertPolicy.MERGE
                and isinstance(existing, IFileTree)
                and isinstance(entry, IFileTree)
            ):
                entry.detach()
                existing.merge(entry, overwrites=True)
                return True
            if policy == IFileTree.InsertPolicy.REPLACE:
                self.remove(existing)
            else:
                return False
        entry.detach()
        entry._parent = self
        self._children.append(entry)
        return True

    def move(
        self,
        entry: FileTreeEntry,
        path: str = "",
        policy: InsertPolicy = InsertPolicy.FAIL_IF_EXISTS,
    ) -> bool:
        if self._is_ancestor_or_self(entry):
            return False

        parts = self._split_parts(path)
        if not parts or path.endswith(("/", "\\")):
            parent_parts = parts
            new_name = entry._name
        else:
            parent_parts = parts[:-1]
            new_name = parts[-1]

        # Walk existing prefix of `parent_parts` BEFORE creating any directories:
        # prevents both cycle creation under `entry` via new subdirs and ValueError
        # when an existing intermediate path segment is a regular file.
        cur: IFileTree = self
        existing_parent: IFileTree | None = self
        for part in parent_parts:
            nxt = cur._find_direct(part)
            if nxt is None:
                existing_parent = None
                break
            if nxt is entry or not isinstance(nxt, IFileTree):
                return False
            if nxt._is_ancestor_or_self(entry):
                return False
            cur = nxt
            existing_parent = cur

        if existing_parent is not None:
            if existing_parent._is_ancestor_or_self(entry):
                return False
            existing = existing_parent._find_direct(new_name)
            if existing is entry:
                entry._name = new_name
                return True
            if existing is not None:
                if (
                    policy == IFileTree.InsertPolicy.MERGE
                    and isinstance(existing, IFileTree)
                    and isinstance(entry, IFileTree)
                ):
                    if existing._is_ancestor_or_self(entry):
                        return False
                    entry.detach()
                    existing.merge(entry, overwrites=True)
                    return True
                if policy == IFileTree.InsertPolicy.REPLACE:
                    existing_parent.remove(existing)
                else:
                    return False
            dest_dir = existing_parent
        else:
            dest_dir = self.addDirectory("/".join(parent_parts))

        entry.detach()
        entry._name = new_name
        entry._parent = dest_dir
        dest_dir._children.append(entry)
        return True

    def copy(
        self,
        entry: FileTreeEntry,
        path: str = "",
        policy: InsertPolicy = InsertPolicy.FAIL_IF_EXISTS,
    ) -> FileTreeEntry | None:
        cloned = _clone_entry(entry)
        if self.move(cloned, path, policy=policy):
            return cloned
        return None

    def merge(
        self, source: IFileTree, overwrites: bool = False
    ) -> dict[FileTreeEntry, FileTreeEntry] | int:
        merged_count = 0
        for child in list(source._children):
            existing = self._find_direct(child._name)
            if isinstance(child, IFileTree) and isinstance(existing, IFileTree):
                existing.merge(child, overwrites=overwrites)
                child.detach()
                merged_count += 1
            elif existing is not None:
                if overwrites:
                    self.remove(existing)
                    child.detach()
                    child._parent = self
                    self._children.append(child)
                    merged_count += 1
            else:
                child.detach()
                child._parent = self
                self._children.append(child)
                merged_count += 1
        return merged_count

    def createOrphanTree(self, name: str = "") -> IFileTree:
        return IFileTree(name)


def _clone_entry(entry: FileTreeEntry) -> FileTreeEntry:
    if isinstance(entry, IFileTree):
        tree = IFileTree(entry._name)
        for child in entry._children:
            cloned_child = _clone_entry(child)
            cloned_child._parent = tree
            tree._children.append(cloned_child)
        return tree
    return FileTreeEntry(entry._name, is_dir=False)


def build_file_tree(paths: Sequence[str]) -> IFileTree:
    """Build an in-memory ``IFileTree`` populated with the given relative archive paths."""
    root = IFileTree("")
    for raw in paths:
        norm = raw.replace("\\", "/")
        if not norm or norm == ".":
            continue
        if norm.endswith("/"):
            root.addDirectory(norm.rstrip("/"))
        else:
            root.addFile(norm)
    return root


class ModDataChecker(GameFeature):
    """MO2 ``mobase.ModDataChecker`` contract."""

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
    """MO2 ``mobase.LocalSavegames`` contract."""

    def mappings(self, profile_save_dir: QDir) -> list[Mapping]:
        _ = profile_save_dir
        return []

    def prepareProfile(self, profile: Any) -> bool:
        _ = profile
        return False


class ISaveGame:
    """MO2 ``mobase.ISaveGame`` contract."""

    def getFilepath(self) -> str:
        return ""

    def getCreationTime(self) -> QDateTime:
        return QDateTime.currentDateTime()

    def getName(self) -> str:
        return ""

    def getSaveGroupIdentifier(self) -> str:
        return ""

    def allFiles(self) -> list[str]:
        fp = self.getFilepath()
        return [fp] if fp else []


class IPlugin:
    """MO2 ``mobase.IPlugin`` base interface."""

    def init(self, organizer: Any) -> bool:
        _ = organizer
        return True

    def name(self) -> str:
        return ""

    def author(self) -> str:
        return ""

    def description(self) -> str:
        return ""

    def version(self) -> VersionInfo:
        return VersionInfo(1, 0, 0)

    def isActive(self) -> bool:
        return True

    def settings(self) -> list[PluginSetting]:
        return []


class IPluginDiagnose:
    """MO2 ``mobase.IPluginDiagnose`` standalone mixin (MUST NOT inherit ``IPlugin``)."""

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
    """MO2 ``mobase.IPluginGame`` base interface."""

    def gameName(self) -> str:
        return ""

    def gameShortName(self) -> str:
        return ""

    def gameNexusName(self) -> str:
        return ""

    def validShortNames(self) -> list[str]:
        return []

    def binaryName(self) -> str:
        return ""

    def dataDirectory(self) -> QDir:
        return QDir(".")

    def savesDirectory(self) -> QDir:
        return QDir(".")

    def documentsDirectory(self) -> QDir:
        return QDir(".")

    def steamAPPId(self) -> str:
        return ""

    def nexusGameID(self) -> int:
        return 0

    def executableForcedLoads(self) -> list[ExecutableForcedLoadSetting]:
        return []

    def executables(self) -> list[ExecutableInfo]:
        return []

    def listSaves(self, folder: QDir) -> list[ISaveGame]:
        _ = folder
        return []

    def detectGame(self) -> None:
        pass

    def isInstalled(self) -> bool:
        return False

    def gameDirectory(self) -> QDir:
        return QDir(".")

    def looksValid(self, directory: QDir) -> bool:
        _ = directory
        return False

    def setGamePath(self, path: str) -> None:
        _ = path

    def iniFiles(self) -> list[str]:
        return []

    def DLCPlugins(self) -> list[str]:
        return []

    def CCPlugins(self) -> list[str]:
        return []

    def loadOrderMechanism(self) -> LoadOrderMechanism:
        return LoadOrderMechanism.NONE

    def sortMechanism(self) -> SortMechanism:
        return SortMechanism.NONE

    def gameVersion(self) -> str:
        return ""

    def gameIcon(self) -> QIcon:
        return QIcon()

    def gameVariant(self) -> str:
        return ""

    def feature(self, feature_type: type[Any]) -> Any | None:
        _ = feature_type
        return None


# ---------------------------------------------------------------------------
# Fake MO2 runtime objects for opaque-box plugin testing
# ---------------------------------------------------------------------------


class FakeModInterface:
    """Fake ``mobase.IModInterface`` backed by a real temp directory."""

    def __init__(
        self,
        name: str,
        absolute_path: Path,
        *,
        state: ModState = ModState.EXISTS | ModState.ACTIVE,
        priority: int = 0,
        is_separator: bool = False,
        is_foreign: bool = False,
        version: str = "1.0.0",
    ) -> None:
        self._name = name
        self._path = absolute_path
        self._state = state
        self._priority = priority
        self._is_separator = is_separator
        self._is_foreign = is_foreign
        self._version = VersionInfo(version)

    def name(self) -> str:
        return self._name

    def absolutePath(self) -> str:
        return str(self._path)

    def isSeparator(self) -> bool:
        return self._is_separator

    def isForeign(self) -> bool:
        return self._is_foreign

    def isBackup(self) -> bool:
        return False

    def isOverwrite(self) -> bool:
        return False

    def version(self) -> VersionInfo:
        return self._version

    def priority(self) -> int:
        return self._priority


class FakeModList:
    """Fake ``mobase.IModList`` preserving priority ordering and mod state."""

    def __init__(self, mods: Sequence[FakeModInterface] = ()) -> None:
        self._mods: dict[str, FakeModInterface] = {m.name(): m for m in mods}

    def add_mod(self, mod: FakeModInterface) -> None:
        self._mods[mod.name()] = mod

    def allMods(self) -> list[str]:
        return list(self._mods.keys())

    def allModsByProfilePriority(self, profile: Any = None) -> list[str]:
        _ = profile
        ordered = sorted(self._mods.values(), key=lambda m: m.priority())
        return [m.name() for m in ordered]

    def getMod(self, name: str) -> FakeModInterface | None:
        return self._mods.get(name)

    def state(self, name: str) -> ModState:
        mod = self._mods.get(name)
        return mod._state if mod is not None else ModState(0)

    def priority(self, name: str) -> int:
        mod = self._mods.get(name)
        return mod.priority() if mod is not None else -1


class FakeProfile:
    """Fake ``mobase.IProfile`` supporting local saves and profile directories."""

    def __init__(
        self,
        name: str = "Default",
        absolute_path: Path | None = None,
        *,
        local_saves: bool = True,
    ) -> None:
        self._name = name
        self._path = absolute_path if absolute_path is not None else Path(".")
        self._local_saves = local_saves

    def name(self) -> str:
        return self._name

    def absolutePath(self) -> str:
        return str(self._path)

    def localSavesEnabled(self) -> bool:
        return self._local_saves

    def localSettingsEnabled(self) -> bool:
        return True


class FakeGameFeatures:
    """MO2 v2.5 ``IGameFeatures`` registry."""

    def __init__(self) -> None:
        self._features: dict[type[Any], Any] = {}

    def registerFeature(
        self,
        game_or_feature: Any,
        feature: Any = None,
        priority: int = 0,
        replace: bool = False,
    ) -> bool:
        _ = (priority, replace)
        # Support both MO2 v2.5 2-arg registerFeature(feature, priority=0)
        # and 3-arg registerFeature(game_or_names, feature, priority=0)
        if isinstance(game_or_feature, GameFeature):
            actual = game_or_feature
        elif feature is not None and not isinstance(feature, (int, bool)):
            actual = feature
        else:
            actual = game_or_feature
        for base in (ModDataChecker, LocalSavegames, SaveGameInfo, UnmanagedMods, GameFeature):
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
    """Fake ``mobase.IOrganizer`` exposing public lifecycle hooks and settings."""

    def __init__(
        self,
        *,
        game_dir: Path,
        mods_path: Path,
        overwrite_path: Path,
        profile_path: Path | None = None,
        profile_name: str = "Default",
        managed_game: Any = None,
        mods: Sequence[FakeModInterface] = (),
        settings: dict[tuple[str, str], Any] | None = None,
    ) -> None:
        self._game_dir = game_dir
        self._mods_path = mods_path
        self._overwrite_path = overwrite_path
        self._profile = FakeProfile(
            name=profile_name,
            absolute_path=profile_path if profile_path is not None else overwrite_path.parent / "profiles" / profile_name,
        )
        self._managed_game = managed_game
        self._mod_list = FakeModList(mods)
        self._game_features = FakeGameFeatures()
        self._settings: dict[tuple[str, str], Any] = dict(settings) if settings else {}
        self._plugin_defaults: dict[tuple[str, str], Any] = {}
        self._about_to_run_callbacks: list[Callable[..., Any]] = []
        self._finished_run_callbacks: list[Callable[..., Any]] = []
        self._profile_changed_callbacks: list[Callable[..., Any]] = []

    def register_plugin_defaults(self, plugin: Any) -> None:
        """Record a plugin's declared ``PluginSetting`` defaults (mirrors real MO2)."""
        pname = plugin.name() if callable(getattr(plugin, "name", None)) else ""
        if callable(getattr(plugin, "settings", None)):
            for setting in plugin.settings():
                if hasattr(setting, "key") and hasattr(setting, "default_value"):
                    self._plugin_defaults[(pname, setting.key)] = setting.default_value

    def set_plugin_setting(self, plugin_name: str, key: str, value: Any) -> None:
        self._settings[(plugin_name, key)] = value

    def set_managed_game(self, game: Any) -> None:
        self._managed_game = game

    def set_profile(self, profile: FakeProfile) -> None:
        old = self._profile
        self._profile = profile
        for cb in self._profile_changed_callbacks:
            cb(old, profile)

    def managedGame(self) -> Any:
        return self._managed_game

    def modsPath(self) -> str:
        return str(self._mods_path)

    def overwritePath(self) -> str:
        return str(self._overwrite_path)

    def basePath(self) -> str:
        return str(self._overwrite_path.parent)

    def profile(self) -> FakeProfile:
        return self._profile

    def profileName(self) -> str:
        return self._profile.name()

    def profilePath(self) -> str:
        return self._profile.absolutePath()

    def modList(self) -> FakeModList:
        return self._mod_list

    def gameFeatures(self) -> FakeGameFeatures:
        return self._game_features

    def pluginSetting(self, plugin_name: str, key: str) -> Any:
        if (plugin_name, key) in self._settings:
            return self._settings[(plugin_name, key)]
        if (plugin_name, key) in self._plugin_defaults:
            return self._plugin_defaults[(plugin_name, key)]
        return None

    def setPluginSetting(self, plugin_name: str, key: str, value: Any) -> None:
        self._settings[(plugin_name, key)] = value

    def onAboutToRun(self, callback: Callable[..., Any]) -> bool:
        self._about_to_run_callbacks.append(callback)
        return True

    def onFinishedRun(self, callback: Callable[..., Any]) -> bool:
        self._finished_run_callbacks.append(callback)
        return True

    def onProfileChanged(self, callback: Callable[..., Any]) -> bool:
        self._profile_changed_callbacks.append(callback)
        return True

    def trigger_about_to_run(
        self, app_name: str = "Fable.exe", cwd: str = "", args: str = ""
    ) -> list[bool]:
        """Invoke all registered ``onAboutToRun`` hooks cleanly."""
        results: list[bool] = []
        for cb in self._about_to_run_callbacks:
            try:
                res = cb(app_name, QDir(cwd or str(self._game_dir)), args)
            except TypeError:
                res = cb(app_name)
            results.append(True if res is None else bool(res))
        return results


# ---------------------------------------------------------------------------
# basic_game & basic_features shims (matching modorganizer-basic_games)
# ---------------------------------------------------------------------------


class BasicGameSaveGame(ISaveGame):
    """Standard ``basic_features.BasicGameSaveGame`` base implementation."""

    def __init__(self, filepath: Path | str) -> None:
        self._filepath = Path(str(filepath))

    def getFilepath(self) -> str:
        return str(self._filepath)

    def getCreationTime(self) -> QDateTime:
        if self._filepath.exists():
            return QDateTime.fromSecsSinceEpoch(self._filepath.stat().st_mtime)
        return QDateTime.currentDateTime()

    def getName(self) -> str:
        return self._filepath.stem

    def getSaveGroupIdentifier(self) -> str:
        return self._filepath.stem

    def allFiles(self) -> list[str]:
        return [str(self._filepath)]


class GlobPatterns:
    """Minimal ``basic_features.GlobPatterns`` matching helper."""

    def __init__(
        self,
        unfold: Sequence[str] = (),
        valid: Sequence[str] = (),
        delete: Sequence[str] = (),
        move: dict[str, str] | None = None,
    ) -> None:
        self.unfold = list(unfold)
        self.valid = list(valid)
        self.delete = list(delete)
        self.move = dict(move) if move else {}


class BasicModDataChecker(ModDataChecker):
    """Standard ``basic_features.BasicModDataChecker`` base implementation."""

    def __init__(self, patterns: GlobPatterns | None = None) -> None:
        self._patterns = patterns or GlobPatterns()


class BasicLocalSavegames(LocalSavegames):
    """Standard ``basic_features.BasicLocalSavegames`` mapping ``profile_save_dir`` -> ``saves_dir``."""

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
    """Standard ``basic_game.BasicGame`` class-attribute-driven MO2 base plugin."""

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
        for base in (ModDataChecker, LocalSavegames, SaveGameInfo, UnmanagedMods, GameFeature):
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
        if self._organizer is not None and hasattr(self._organizer, "gameFeatures"):
            return self._organizer.gameFeatures().gameFeature(feature_type)
        return None

    def name(self) -> str:
        return self.Name or f"{self.GameName} Support Plugin"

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

    def nexusGameID(self) -> int:
        return int(self.GameNexusId)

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

    def dataDirectory(self) -> QDir:
        if self.GameDataPath:
            return QDir(str(Path(self._gamePath or ".") / self.GameDataPath))
        return self.gameDirectory()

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

    def looksValid(self, directory: QDir) -> bool:
        return directory.exists(self.binaryName())

    def isInstalled(self) -> bool:
        return bool(self._gamePath) and self.looksValid(QDir(self._gamePath))

    def detectGame(self) -> None:
        pass

    def listSaves(self, folder: QDir) -> list[ISaveGame]:
        ext = self.GameSaveExtension.lstrip(".").lower()
        saves: list[ISaveGame] = []
        root = Path(folder.absolutePath())
        if not root.is_dir():
            return saves
        for item in sorted(root.iterdir()):
            if item.is_file() and (not ext or item.suffix.lstrip(".").lower() == ext):
                saves.append(BasicGameSaveGame(item))
        return saves


# ---------------------------------------------------------------------------
# sys.modules Environment Manager & Plugin Discovery Helpers
# ---------------------------------------------------------------------------


def _build_shim_modules() -> dict[str, types.ModuleType]:
    pyqt6 = types.ModuleType("PyQt6")
    qtcore = types.ModuleType("PyQt6.QtCore")
    qtgui = types.ModuleType("PyQt6.QtGui")
    qtwidgets = types.ModuleType("PyQt6.QtWidgets")

    def _populate(mod: types.ModuleType, exports: Sequence[tuple[str, Any]]) -> None:
        for attr_name, attr_obj in exports:
            setattr(mod, attr_name, attr_obj)

    _populate(
        qtcore,
        (
            ("QDir", QDir),
            ("QFileInfo", QFileInfo),
            ("QDateTime", QDateTime),
            ("QStandardPaths", QStandardPaths),
        ),
    )
    _populate(qtgui, (("QIcon", QIcon), ("QPixmap", QPixmap)))
    _populate(qtwidgets, (("QWidget", QWidget), ("QMessageBox", QMessageBox)))

    pyqt6.QtCore = qtcore  # type: ignore[attr-defined]
    pyqt6.QtGui = qtgui  # type: ignore[attr-defined]
    pyqt6.QtWidgets = qtwidgets  # type: ignore[attr-defined]

    mobase_mod = types.ModuleType("mobase")
    _populate(
        mobase_mod,
        (
            ("ReleaseType", ReleaseType),
            ("VersionInfo", VersionInfo),
            ("PluginSetting", PluginSetting),
            ("IPlugin", IPlugin),
            ("IPluginGame", IPluginGame),
            ("IPluginDiagnose", IPluginDiagnose),
            ("ModDataChecker", ModDataChecker),
            ("FileTreeEntry", FileTreeEntry),
            ("IFileTree", IFileTree),
            ("Mapping", Mapping),
            ("LocalSavegames", LocalSavegames),
            ("ISaveGame", ISaveGame),
            ("ExecutableForcedLoadSetting", ExecutableForcedLoadSetting),
            ("ExecutableInfo", ExecutableInfo),
            ("ModState", ModState),
            ("LoadOrderMechanism", LoadOrderMechanism),
            ("SortMechanism", SortMechanism),
            ("ProfileSetting", ProfileSetting),
            ("GameFeature", GameFeature),
            ("SaveGameInfo", SaveGameInfo),
            ("UnmanagedMods", UnmanagedMods),
        ),
    )

    basic_game_mod = types.ModuleType("basic_game")
    basic_game_mod.BasicGame = BasicGame  # type: ignore[attr-defined]

    basic_features_mod = types.ModuleType("basic_features")
    basic_features_mod.BasicModDataChecker = BasicModDataChecker  # type: ignore[attr-defined]
    basic_features_mod.GlobPatterns = GlobPatterns  # type: ignore[attr-defined]
    basic_features_mod.BasicLocalSavegames = BasicLocalSavegames  # type: ignore[attr-defined]
    basic_features_mod.BasicGameSaveGame = BasicGameSaveGame  # type: ignore[attr-defined]

    bf_checker = types.ModuleType("basic_features.basic_mod_data_checker")
    bf_checker.BasicModDataChecker = BasicModDataChecker  # type: ignore[attr-defined]
    bf_checker.GlobPatterns = GlobPatterns  # type: ignore[attr-defined]

    bf_saves = types.ModuleType("basic_features.basic_local_savegames")
    bf_saves.BasicLocalSavegames = BasicLocalSavegames  # type: ignore[attr-defined]

    bf_save_info = types.ModuleType("basic_features.basic_save_game_info")
    bf_save_info.BasicGameSaveGame = BasicGameSaveGame  # type: ignore[attr-defined]

    basic_features_mod.basic_mod_data_checker = bf_checker  # type: ignore[attr-defined]
    basic_features_mod.basic_local_savegames = bf_saves  # type: ignore[attr-defined]
    basic_features_mod.basic_save_game_info = bf_save_info  # type: ignore[attr-defined]

    # Also expose under games.basic_game / games.basic_features for MO2 package layouts
    games_pkg = types.ModuleType("games")
    games_pkg.basic_game = basic_game_mod  # type: ignore[attr-defined]
    games_pkg.basic_features = basic_features_mod  # type: ignore[attr-defined]

    return {
        "PyQt6": pyqt6,
        "PyQt6.QtCore": qtcore,
        "PyQt6.QtGui": qtgui,
        "PyQt6.QtWidgets": qtwidgets,
        "mobase": mobase_mod,
        "basic_game": basic_game_mod,
        "basic_features": basic_features_mod,
        "basic_features.basic_mod_data_checker": bf_checker,
        "basic_features.basic_local_savegames": bf_saves,
        "basic_features.basic_save_game_info": bf_save_info,
        "games": games_pkg,
        "games.basic_game": basic_game_mod,
        "games.basic_features": basic_features_mod,
    }


class Mo2ShimEnvironment:
    """Context manager installing opaque-box ``mobase``/``PyQt6``/``basic_game`` shims cleanly."""

    def __init__(self, stdpaths_base: Path) -> None:
        self._stdpaths_base = stdpaths_base
        self._saved: dict[str, types.ModuleType | None] = {}
        self._loaded_plugins: list[str] = []
        self._plugin_dirs: set[Path] = set()
        self._pre_enter_modules: set[str] = set()
        self._prev_stdpaths: Path = QStandardPaths._base_dir
        self.modules: dict[str, types.ModuleType] = {}

    def __enter__(self) -> Self:
        self._pre_enter_modules = set(sys.modules.keys())
        self._prev_stdpaths = QStandardPaths._base_dir
        QStandardPaths.set_base_dir(self._stdpaths_base)
        self.modules = _build_shim_modules()
        for mod_name, mod_obj in self.modules.items():
            self._saved[mod_name] = sys.modules.get(mod_name)
            sys.modules[mod_name] = mod_obj
        return self

    def __exit__(self, *_exc: object) -> None:
        for mod_name in self._loaded_plugins:
            sys.modules.pop(mod_name, None)
        if self._plugin_dirs:
            for mod_name in list(sys.modules.keys()):
                if mod_name in self._pre_enter_modules or mod_name in self._saved:
                    continue
                mod_obj = sys.modules.get(mod_name)
                mod_file = getattr(mod_obj, "__file__", None)
                if isinstance(mod_file, str) and mod_file:
                    try:
                        resolved_file = Path(mod_file).resolve()
                    except OSError:
                        continue
                    if any(
                        resolved_file == d or d in resolved_file.parents
                        for d in self._plugin_dirs
                    ):
                        sys.modules.pop(mod_name, None)
        for mod_name, prev in self._saved.items():
            if prev is None:
                sys.modules.pop(mod_name, None)
            else:
                sys.modules[mod_name] = prev
        QStandardPaths.set_base_dir(self._prev_stdpaths)

    @property
    def mobase(self) -> types.ModuleType:
        return self.modules["mobase"]

    def load_plugins(self, module_path: Path) -> list[Any]:
        """Load an MO2 plugin file via ``createPlugins()`` or ``createPlugin()``."""
        self._plugin_dirs.add(module_path.resolve().parent)
        mod_name = f"_fablex_e2e_mo2_{module_path.stem}_{len(self._loaded_plugins)}"
        self._loaded_plugins.append(mod_name)
        return load_mo2_plugins(module_path, module_name=mod_name)


def load_mo2_plugins(
    module_path: Path, *, module_name: str | None = None
) -> list[Any]:
    """Import an MO2 plugin module and instantiate plugins via ``createPlugins()`` or ``createPlugin()``."""
    if not module_path.is_file():
        msg = f"MO2 plugin file not found: {module_path}"
        raise FileNotFoundError(msg)

    mod_name = module_name or f"_fablex_e2e_mo2_{module_path.stem}"
    spec = importlib.util.spec_from_file_location(mod_name, str(module_path))
    if spec is None or spec.loader is None:
        msg = f"Could not create module spec for {module_path}"
        raise ImportError(msg)

    module = importlib.util.module_from_spec(spec)
    sys.modules[mod_name] = module
    plugin_dir = str(module_path.parent)
    added_sys_path = False
    if plugin_dir not in sys.path:
        sys.path.insert(0, plugin_dir)
        added_sys_path = True
    try:
        spec.loader.exec_module(module)
    finally:
        if added_sys_path and plugin_dir in sys.path:
            sys.path.remove(plugin_dir)

    if hasattr(module, "createPlugins") and callable(module.createPlugins):
        created = module.createPlugins()
        return list(created)
    if hasattr(module, "createPlugin") and callable(module.createPlugin):
        return [module.createPlugin()]

    msg = f"MO2 plugin {module_path} defines neither createPlugins() nor createPlugin()"
    raise AssertionError(msg)


def find_game_feature(
    game: Any, organizer: Any, feature_cls: type[Any]
) -> Any | None:
    """Resolve an MO2 game feature across both v2.4 (``game.feature``) and v2.5 (``organizer.gameFeatures``)."""
    if hasattr(game, "feature") and callable(game.feature):
        feat = game.feature(feature_cls)
        if feat is not None:
            return feat

    if organizer is not None and hasattr(organizer, "gameFeatures"):
        gf = organizer.gameFeatures()
        if hasattr(gf, "gameFeature"):
            feat = gf.gameFeature(feature_cls)
            if feat is not None:
                return feat

    raw_features = getattr(game, "_features", None)
    if isinstance(raw_features, dict):
        for val in raw_features.values():
            if isinstance(val, feature_cls):
                return val
    return None
