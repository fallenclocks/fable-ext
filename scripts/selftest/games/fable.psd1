# Self-test game profile: Fable (Playground Games, ForzaTech engine).
# Early Access starts 2027-02-18. Fill in every value marked TODO on day one: see
# docs/src/content/docs/architecture/fable-day-one.md for the checklist and how to find
# each value. While Todo below is not empty the self-test prints it before starting, so
# nobody mistakes a guess for a confirmed value.
#
# Values starting with 'TODO' are unknown. The script never uses them as they are:
#   - ExeRel 'TODO': it tries ExeCandidates, then lists the .exe files in the install
#     folder and uses the only likely one (or asks you to pass -ExeRel).
#   - StorePackagePattern 'TODO': it finds the Store copy from the XboxGames folder only.
#   - Args, SaveArg empty: no extra launch arguments, and -Save is refused.
@{
    Name          = 'Fable'
    # Confirmed from the Steam store page (store.steampowered.com/app/2769570).
    SteamAppId    = '2769570'
    # TODO(day one): path of the game EXE inside the Steam install folder. The MO2
    # plugin and the release notes assume Fable.exe in the install root.
    ExeRel        = 'TODO'
    ExeCandidates = @('Fable.exe', 'Fable_Steam.exe', 'bin\Fable.exe', 'Game\Fable.exe')

    # 'steam' starts the game with steam.exe -applaunch <SteamAppId>, the way players do.
    # TODO(day one): if the EXE also runs when started directly, keep 'steam' anyway.
    LaunchVia     = 'steam'
    # TODO(day one): arguments that skip a launcher, intro videos or a splash screen.
    Args          = @()
    # TODO(day one): argument that loads a save directly, with {0} for the save name.
    # Empty means -Save is not supported for this game.
    SaveArg       = ''
    SaveHint      = 'TODO: where Fable keeps its saves'
    # TODO(day one): the save folder ({Documents}, {LocalAppData} and %VARS% expand). The
    # gameplay tests copy it before a check may change a save, and refuse without it.
    SaveDir       = 'TODO'
    # Optional, for -Save: what a save's file or folder is called (SavePattern, for -Save
    # newest; SaveSkip lists other files that match it), and the game's own log with a
    # pattern that appears once a save is loaded (SaveLoadedLog, SaveLoadedPattern; {0} is
    # the save name).
    # TODO(day one): a small loose file the game opens after its first frame, relative to
    # the install folder. The gameplay tests replace it with its own copy.
    BenchFile     = 'TODO'
    # TODO(day one): only if the game opens no loose files. The smallest archive it opens
    # after its first frame, relative to the install folder. Used while BenchFile is TODO.
    BenchArchive  = 'TODO'

    # Files other mod tools put next to the game EXE (proxy DLLs, ReShade, generic
    # loaders). version.dll and FableExtMods are checked separately.
    # TODO(day one): add Fable-specific mod tool files once the first mods appear
    # (OtherModFiles takes paths relative to the install folder).
    OtherModFiles = @()
    OtherModFilesNextToExe = @(
        'winmm.dll', 'dxgi.dll', 'd3d12.dll', 'd3d11.dll', 'dinput8.dll', 'winhttp.dll',
        'dsound.dll', 'xinput1_3.dll', 'ReShade.ini', 'reshade-shaders', 'ReShade64.dll',
        'opengl32.dll'
    )
    OtherModDirsNonEmpty = @()
    IgnoreInModDirs      = @()
    ModPackageDirs       = @()
    ModPackageManifest   = ''
    OtherModHint         = 'ReShade and other DLL loaders'
    VersionDllOwnerHint  = 'another mod loader'

    # Microsoft Store / PC Game Pass copy. FableExt must refuse it (FX-E502); the
    # gamepass scenario checks that.
    # TODO(day one): the Store package name or display name, as wildcard. Run
    #   Get-AppxPackage | Where-Object Name -like '*Fable*' | Select Name, PackageFamilyName
    # Xbox Game Studios packages often have an opaque name (Microsoft.<hex>); the
    # display name is matched too.
    StorePackagePattern = 'TODO'
    StoreFolderName     = 'Fable'
    # TODO(day one): EXE path inside <drive>:\XboxGames\Fable\Content (often the same as ExeRel).
    StoreExeRel         = ''

    # TODO(day one): does Fable show its own crash reporter after a crash, and does that
    # freeze the game (Cyberpunk does)? $true accepts a hang after the deliberate crash.
    CrashMayHang  = $true
    CrashReporterHint = "If the game's own crash reporter window pops up, close it without sending."

    # A first launch compiles shaders and may sign in to Xbox services, so the limits
    # are wider than Cyberpunk's.
    # TODO(day one): tighten once a real first and second launch have been timed.
    Timeouts = @{
        StartSeconds     = 180
        NoBootSeconds    = 300
        NoFramesSeconds  = 900
        HangSeconds      = 120
        TotalMinutes     = 25
        CrashWaitSeconds = 120
    }
    # No real world hook yet: world-ready fires after this many frames.
    WorldReadyAfterFrames = 900
    FrameBudgets = @{ live_frames = 2400; world_ready_frames = 3600; world_case_frames = 1800; hot_reload_frames = 1200; tick_sample_frames = 300 }

    # Sledgehammer's own self-test harness reads this profile too
    # (Run-SledgehammerHarness-*.cmd pass it with -GameProfile). Keys here override the
    # ones above for that harness only: it counts frames after Stage 1 (LiveFrames),
    # faults the crash run on frame FaultAfterFrames, and falls back to Stage 1 after
    # Stage1FallbackSeconds when no Present hook came from swapchain creation.
    Sledgehammer = @{
        LiveFrames            = 1200
        FaultAfterFrames      = 300
        Stage1FallbackSeconds = 600
    }

    # TODO(day one): where frame generation is switched on and off in Fable's settings.
    FrameGenSetting = "the game's graphics settings, frame generation"

    # Release-day recon (recon.ps1, Run-Recon-Fable.cmd). Search terms for the lifecycle
    # functions FableExt hooks: case-insensitive substrings of strings in the EXE. Guesses
    # from ForzaTech logging conventions; replace with what works on day one.
    # TODO(day one): keep the terms that found the real functions, drop the rest.
    Recon = @{
        Grep = @{
            'game.world_loaded' = @('world loaded', 'worldloaded', 'loadworld', 'level loaded', 'streaming complete', 'onworldready')
            'game.save_game'    = @('savegame', 'save game', 'saving', 'autosave', 'checkpoint', '.sav')
            'game.load_game'    = @('loadgame', 'load game', 'loading save', 'loadsave', 'restore')
        }
    }

    # Anything still to confirm. Empty this when the values above are confirmed.
    Todo = @(
        'SaveDir and BenchFile (or BenchArchive): the save folder and a file to replace, for the gameplay tests',
        'ExeRel: the game EXE path inside the Steam install folder',
        'Args: launcher or intro skip arguments, if any',
        'SaveArg: a load-a-save launch argument, if any',
        'OtherModFiles: Fable-specific mod tool files',
        'StorePackagePattern and StoreExeRel: the Game Pass package and EXE',
        'CrashMayHang: how the game behaves after a crash',
        'Timeouts: measured first and second launch times',
        'FrameGenSetting: where frame generation is in the settings',
        'Recon.Grep: search terms that find the lifecycle functions'
    )
}
