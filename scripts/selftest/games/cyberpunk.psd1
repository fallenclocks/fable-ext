# Self-test game profile: Cyberpunk 2077, the pre-release stand-in (Steam, DX12,
# single player, no anti-cheat). Every value here was confirmed in the real game
# (Steam build 27201887, exe 3.0.88). See fable.psd1 for what each key means.
@{
    Name          = 'Cyberpunk 2077'
    SteamAppId    = '1091500'
    ExeRel        = 'bin\x64\Cyberpunk2077.exe'
    ExeCandidates = @()

    # Cyberpunk2077.exe started on its own exits 0 and hands over to Steam, so the
    # script starts it through steam.exe -applaunch.
    LaunchVia     = 'steam'
    # --launcher-skip: Steam starts the CD PROJEKT RED launcher first without it.
    Args          = @('--launcher-skip', '-skipStartScreen')
    # {0} is the save name given with -Save.
    SaveArg       = '-save={0}'
    SaveHint      = 'Saved Games\CD Projekt Red\Cyberpunk 2077'
    # Copied by the gameplay tests before a check may change a save.
    SaveDir       = '%USERPROFILE%\Saved Games\CD Projekt Red\Cyberpunk 2077'

    # A save is a folder: ManualSave-0, AutoSave-1, QuickSave-2.
    SavePattern   = '*Save-*'

    # Files and folders other mod frameworks drop into the game. Any of them can hook
    # DX12 or the loader and would make results meaningless.
    OtherModFiles = @(
        'bin\x64\winmm.dll', 'bin\x64\dxgi.dll', 'bin\x64\d3d12.dll', 'bin\x64\d3d11.dll',
        'bin\x64\dinput8.dll', 'bin\x64\global.ini', 'bin\x64\ReShade.ini', 'bin\x64\reshade-shaders',
        'bin\x64\plugins\cyber_engine_tweaks', 'red4ext', 'engine\tools\scc.exe.bak'
    )
    # Folders that count as mods only when they hold something. The game ships some of
    # them empty apart from a placeholder named in IgnoreInModDirs.
    OtherModDirsNonEmpty = @('archive\pc\mod', 'r6\scripts', 'r6\tweaks')
    IgnoreInModDirs      = @('.stub')
    # Package-style mod folders (REDmod): only subfolders holding PackageManifest are mods.
    # The game can create the folder itself, with other files in it.
    ModPackageDirs       = @('mods')
    ModPackageManifest   = 'info.json'
    OtherModHint         = 'Cyber Engine Tweaks, RED4ext, ReShade and redscript'
    VersionDllOwnerHint  = 'Cyber Engine Tweaks'

    # Microsoft Store / PC Game Pass copy (only for the gamepass scenario, which expects
    # FableExt to refuse it). Name pattern for Get-AppxPackage, and the folder name the
    # Xbox app uses under <drive>:\XboxGames.
    StorePackagePattern = '*Cyberpunk2077*'
    StoreFolderName     = 'Cyberpunk 2077'
    StoreExeRel         = 'bin\x64\Cyberpunk2077.exe'

    # Cyberpunk's own crash reporter freezes the game instead of closing it, so a hang
    # after the deliberate crash counts as the game dying.
    CrashMayHang  = $true
    CrashReporterHint = "If Cyberpunk's own crash reporter window pops up, close it without sending."

    # Watchdog limits in seconds (see selftest.ps1: Invoke-Launch).
    Timeouts = @{
        StartSeconds    = 120   # Steam has started the game process
        NoBootSeconds   = 180   # first result line from the runtime
        NoFramesSeconds = 420   # first heartbeat (first frame presented)
        HangSeconds     = 90    # heartbeats stopped
        TotalMinutes    = 15
        CrashWaitSeconds = 120  # after the crash run says done, wait this long for the fault
    }
    # The stand-in has no real world hook yet: world-ready fires after this many frames.
    WorldReadyAfterFrames = 900
    FrameBudgets = @{ live_frames = 2400; world_ready_frames = 3000; world_case_frames = 1800; hot_reload_frames = 1200; tick_sample_frames = 300 }

    # Wording for the overlay questions.
    FrameGenSetting = 'Settings > Graphics, AMD FSR frame generation'
    # What the overlay check switches on by itself, each in a start of its own: the setting
    # ("<group>|<name>" in the settings file) and what the game writes there ('<value>@<index>').
    # The game offers these values on every graphics card (exe 3.0.88); HDR only while Windows
    # has HDR on.
    SettingsFile = '{LocalAppData}\CD Projekt Red\Cyberpunk 2077\UserSettings.json'
    SwitchedSettings = @{
        framegen  = @('/graphics/presets|FrameGeneration', '"FSR3"@1')
        upscaling = @('/graphics/presets|ResolutionScaling', '"FSR2"@1')
        hdr       = @('/video/display|HDRModes', '"HDR10_PQ"@1')
    }

    # Release-day recon (recon.ps1). Search terms for the lifecycle functions FableExt
    # hooks; case-insensitive substrings of strings in the EXE. On the drill these are
    # generic guesses: the point is timing the pipeline, not finding Cyberpunk's functions.
    Recon = @{
        Grep = @{
            'game.world_loaded' = @('world loaded', 'loadworld', 'worldloaded', 'level loaded')
            'game.save_game'    = @('savegame', 'save game', 'saving game')
            'game.load_game'    = @('loadgame', 'load game', 'loading save')
        }
    }

    # Anything still to confirm. Empty: the profile is ready.
    Todo = @()
}
