# Self-test game profile: Forza Horizon 6 (Playground Games, ForzaTech engine), the
# closest stand-in for Fable before Feb 18 2027. See fable.psd1 for what each key means.
#
# OFFLINE ONLY. FH6 ships Playground's own anti-cheat, which FableExt's safety gate
# does not recognise, and players have reported bans for modding. The self-test
# refuses to start unless Windows Firewall blocks the game EXE from the network
# (RequireFirewallBlock), so here the firewall rule acts as the safety gate. Follow
# "Forza Horizon 6 (offline only)" in README.txt before the first run: launch once
# online with no mods, then add the firewall rule, Steam offline, Steam Cloud off,
# a separate Microsoft account, and never go online again with the proxy installed.
@{
    Name          = 'Forza Horizon 6'
    # Confirmed from the Steam store page (store.steampowered.com/app/2483190).
    SteamAppId    = '2483190'
    # TODO(first run): Forza's support pages name ForzaHorizon6.exe; confirm it sits in
    # the install root, then write it here.
    ExeRel        = 'TODO'
    ExeCandidates = @('ForzaHorizon6.exe')

    LaunchVia     = 'steam'
    # TODO(first run): arguments that skip intro videos, if any.
    Args          = @()
    SaveArg       = ''
    SaveHint      = 'TODO: where FH6 keeps its saves'
    # TODO(first run): the save folder ({Documents}, {LocalAppData} and %VARS% expand). The
    # gameplay tests copy it before a check may change a save, and refuse without it.
    SaveDir       = 'TODO'
    # TODO(first run): a small loose file the game opens after its first frame, relative to
    # the install folder. The gameplay tests replace it with its own copy.
    BenchFile     = 'TODO'
    # TODO(first run): only if the game opens no loose files. The smallest archive it opens
    # after its first frame, relative to the install folder. Used while BenchFile is TODO.
    BenchArchive  = 'TODO'

    # Refuse to run unless an enabled Windows Firewall rule blocks all outbound traffic
    # from the game EXE (and from each path in FirewallBlockAlso, relative to the install
    # folder) on every active network profile, with the firewall on. There is no switch
    # to skip this. The self-test also refuses -KeepInstalled for this game, so the proxy
    # never stays in the folder for a later online launch.
    RequireFirewallBlock = $true
    # TODO(first run): other FH6 programs that go online (a launcher or an anti-cheat
    # process), once their names are known.
    FirewallBlockAlso    = @()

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

    # The gamepass scenario would put the proxy into a Store copy signed in to Xbox
    # services. Not worth the account risk: the Store refusal is tested on Cyberpunk.
    StorePackagePattern = ''
    StoreFolderName     = ''
    StoreExeRel         = ''
    RefuseScenarios     = @{
        gamepass = 'The gamepass scenario is not run on Forza Horizon 6 (anti-cheat and account risk). Test the Store refusal on Cyberpunk 2077.'
    }

    # TODO(first run): does FH6 show its own crash reporter, and does it freeze the game?
    CrashMayHang  = $true
    CrashReporterHint = "If Forza's own crash reporter window pops up, close it without sending."

    # ForzaTech compiles shaders on a first launch and FH6 tries Xbox services before the
    # menu, so these follow Fable's wide limits.
    # TODO(first run): tighten once a real first and second launch have been timed.
    Timeouts = @{
        StartSeconds     = 180
        NoBootSeconds    = 300
        NoFramesSeconds  = 900
        HangSeconds      = 120
        TotalMinutes     = 25
        CrashWaitSeconds = 120
    }
    WorldReadyAfterFrames = 900
    FrameBudgets = @{ live_frames = 2400; world_ready_frames = 3600; world_case_frames = 1800; hot_reload_frames = 1200; tick_sample_frames = 300 }

    # Engine pack (sledgehammer.engine-pack/1) and this game's title in it. Sledgehammer's
    # harness finds engine-packs/forzatech.json above this folder (repository root, or
    # beside games/ in the bundle) and applies its hazards for fh6: discovery probes
    # off (no record scenario), and the firewall rule.
    EnginePack = 'forzatech.json'
    PackTitle  = 'fh6'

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

    # TODO(first run): where frame generation is switched on and off in FH6's settings.
    FrameGenSetting = "the game's video settings, frame generation"

    # Recon search terms (recon.ps1 -Game fh6). Same ForzaTech guesses as fable.psd1:
    # FH6 is where they can be tried before Fable is out.
    Recon = @{
        Grep = @{
            'game.world_loaded' = @('world loaded', 'worldloaded', 'loadworld', 'level loaded', 'streaming complete', 'onworldready')
            'game.save_game'    = @('savegame', 'save game', 'saving', 'autosave', 'checkpoint', '.sav')
            'game.load_game'    = @('loadgame', 'load game', 'loading save', 'loadsave', 'restore')
        }
    }

    Todo = @(
        'SaveDir and BenchFile (or BenchArchive): the save folder and a file to replace, for the gameplay tests',
        'ExeRel: the game EXE path inside the Steam install folder',
        'Args: intro skip arguments, if any',
        'FirewallBlockAlso: other FH6 programs that go online',
        'CrashMayHang: how the game behaves after a crash',
        'Timeouts: measured first and second launch times',
        'FrameGenSetting: where frame generation is in the settings',
        'Anti-cheat module names (for the safety gate, see the Sledgehammer plan, D3)'
    )
}
