# Self-test game profile: Red Dead Redemption 2 (Rockstar, RAGE engine), a stand-in
# for the Sledgehammer gate (Steam, DX12, Story Mode only). See fable.psd1 for what
# each key means.
#
# Known from backlot's live runs on retail Steam RDR2 (Dec 2026): app ID 1174180,
# RDR2.exe in the install root, started with steam.exe -applaunch 1174180 (Steam then
# starts PlayRDR2.exe and the Rockstar Games Launcher, which starts RDR2.exe), and a
# version.dll proxy in the install root loads. Everything in Todo below is still a
# guess until the first self-test run in RDR2.
@{
    Name          = 'Red Dead Redemption 2'
    SteamAppId    = '1174180'
    ExeRel        = 'RDR2.exe'
    ExeCandidates = @()

    # Through Steam, the way players start it. The Rockstar Games Launcher opens first
    # and must be signed in once beforehand.
    LaunchVia     = 'steam'
    Args          = @()
    # With Steam offline the launcher can fail with "couldn't validate the game offline"
    # even after an online sign-in, so RDR2 runs with Steam online (Story Mode only;
    # the self-test never touches Red Dead Online).
    SteamMode     = 'online'

    # RDR2 takes a while to close, and Steam's PlayRDR2.exe stays until it has. A launch
    # started before both are gone gets stuck, so wait for them and then settle.
    HelperProcesses = @('PlayRDR2')
    CloseSeconds    = 60
    ExitWaitSeconds = 300
    SettleSeconds   = 30
    # RDR2 has no launch argument that loads a save.
    SaveArg       = ''
    SaveHint      = 'Documents\Rockstar Games\Red Dead Redemption 2\Profiles'
    # Copied by the gameplay tests before a check may change a save.
    SaveDir       = '{Documents}\Rockstar Games\Red Dead Redemption 2\Profiles'

    # The self-test hooks DX12 Present, so the game must run on DirectX 12, not Vulkan.
    # Checked before any launch; a missing settings file is only a warning.
    SettingsChecks = @(
        @{
            File      = '{Documents}\Rockstar Games\Red Dead Redemption 2\Settings\system.xml'
            MustMatch = '<API>\s*kSettingAPI_DX12\s*</API>'
            Message   = 'RDR2 is not set to DirectX 12. In the game: Settings > Graphics > Advanced Settings > Graphics API > DirectX 12, apply, quit, then run the self-test again.'
        }
    )

    # Files other RDR2 mod tools drop into the game folder. Any of them can hook DX12 or
    # the loader and would make the results meaningless. Backlot's own proxy is
    # version.dll, which is checked separately (VersionDllOwnerHint).
    OtherModFiles = @(
        'ScriptHookRDR2.dll', 'vfs.asi', 'ModManager.Core.dll', 'ModManager.NativeInterop.dll',
        'BacklotLoader.toml', 'BacklotCore.dll'
    )
    OtherModFilesNextToExe = @(
        'winmm.dll', 'dxgi.dll', 'd3d12.dll', 'd3d11.dll', 'dinput8.dll', 'winhttp.dll',
        'dsound.dll', 'xinput1_3.dll', 'xinput1_4.dll', 'ReShade.ini', 'reshade-shaders',
        'ReShade64.dll', 'opengl32.dll'
    )
    # Lenny's Mod Loader (lml), Backlot and ScriptHookRDR2 .NET (scripts).
    OtherModDirsNonEmpty = @('lml', 'Backlot', 'scripts')
    IgnoreInModDirs      = @()
    ModPackageDirs       = @()
    ModPackageManifest   = ''
    OtherModHint         = "Backlot, ScriptHookRDR2, Lenny's Mod Loader and ReShade"
    VersionDllOwnerHint  = "Backlot's proxy loader or an ASI loader"

    # RDR2 has no Microsoft Store / Game Pass copy on PC, so there is nothing for the
    # gamepass scenario to refuse.
    StorePackagePattern = ''
    StoreFolderName     = ''
    StoreExeRel         = ''
    RefuseScenarios     = @{
        gamepass = 'RDR2 has no Microsoft Store / Game Pass copy on PC to test against.'
    }

    CrashMayHang  = $true
    CrashReporterHint = 'If an RDR2 error window pops up after the deliberate crash, close it.'

    # The Rockstar Games Launcher adds a minute or more before RDR2.exe starts, and a
    # first launch after an update rebuilds the shader cache.
    Timeouts = @{
        StartSeconds     = 240
        NoBootSeconds    = 300
        NoFramesSeconds  = 600
        HangSeconds      = 120
        TotalMinutes     = 20
        CrashWaitSeconds = 120
    }
    # No world hook for RDR2: world-ready fires after this many frames, as on Cyberpunk.
    WorldReadyAfterFrames = 900
    FrameBudgets = @{ live_frames = 2400; world_ready_frames = 3600; world_case_frames = 1800; hot_reload_frames = 1200; tick_sample_frames = 300 }

    # RDR2 has no frame generation, so the overlay check skips the frame generation
    # questions.
    HasFrameGen     = $false
    FrameGenSetting = ''

    # Recon search terms (recon.ps1 -Game rdr2). Generic guesses: RDR2 is a stand-in, so
    # the point is the pipeline, not finding RDR2's functions.
    Recon = @{
        Grep = @{
            'game.world_loaded' = @('world loaded', 'loadworld', 'level loaded')
            'game.save_game'    = @('savegame', 'save game', 'saving')
            'game.load_game'    = @('loadgame', 'load game', 'loading save')
        }
    }

    # Confirm on the first self-test run (D2 in the Sledgehammer plan), then empty this.
    Todo = @(
        'CrashMayHang: how RDR2 behaves after the deliberate crash (error window, hang or exit)',
        'Timeouts: measured launch times through the Rockstar Games Launcher',
        'WM_CLOSE: whether RDR2 closes on its own or asks to confirm (the script kills it after 20 s)'
    )
}
