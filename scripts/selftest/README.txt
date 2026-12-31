FableExt self-test (Cyberpunk 2077 stand-in, RDR2 and Forza Horizon 6 for the
Sledgehammer checks, and Fable from Early Access)
=================================================================================

Until Fable is out, the test game is Cyberpunk 2077: use Run-SelfTest.cmd and
Run-OverlayCheck.cmd. From Fable's Early Access (Feb 18 2027) use
Run-SelfTest-Fable.cmd and Run-OverlayCheck-Fable.cmd instead; the steps below are the
same, and the "Fable" section near the end lists what differs. The RDR2 and Forza
Horizon 6 sections list what differs for those games (FH6 is offline only and needs a
firewall rule first).

What this does
--------------
Double-click Run-SelfTest.cmd. It starts Cyberpunk 2077 three times (normal, late
boot, deliberate crash), FableExt checks itself inside the game each time, the game
closes by itself, and a report opens in your browser. It takes about 10-20 minutes and
you do not need to touch anything while it runs. Everything it puts in the game folder
(FableExtMods, version.dll and, if it was not there already, steam_appid.txt) is
removed at the end.

Nothing is uploaded. The report stays in the local\selftest folder next to this file.


Before the first run (one time)
-------------------------------
1. Steam: open Steam, then Steam menu > Go Offline. Keep Steam open. (RDR2 is the
   exception: keep Steam online for it, see its section.)
2. Mods off: the game folder must have no other mods.
   - In Vortex, switch to an empty profile (Profiles tab > add a new profile > Enable),
     or use Purge (Mods tab > the purge button). Your mod list is kept; it just
     removes the files from the game folder until you deploy again.
   - Cyber Engine Tweaks, RED4ext, ReShade and redscript all hook the game and would
     spoil the results. The self-test refuses to start if it finds them and tells you
     which files are in the way.
3. In Cyberpunk's settings (start the game once normally if you have not yet):
   - Turn OFF HDR, frame generation and dynamic resolution for the automated run.
   - Turn OFF the AMD Radeon overlay: AMD Software > Settings (gear) > Preferences >
     In-Game Overlay off.
   - Have at least one save. Not required, but it lets you use -Save later.
4. The zip: for main, download fable-ext-selftest-win64.zip from the "selftest-latest"
   pre-release (https://github.com/fallenclocks/fable-ext/releases/tag/selftest-latest;
   CI replaces it on every push to main). To test a pull request, use the bundle linked
   in its "Self-test bundle" comment instead.
   If Windows downloaded it from a browser, right-click the zip > Properties >
   tick "Unblock" > OK, before extracting. Extract the whole zip to a normal folder
   such as Documents\fable-ext-selftest (not inside the game folder).


Run it
------
1. Double-click Run-SelfTest.cmd.
   If Windows shows "Windows protected your PC", click "More info" > "Run anyway".
2. Leave the PC alone until the window says Done. The game will open and close by
   itself up to five times (once more if a run crashes).
   During the crash run the game is crashed on purpose. If Cyberpunk's own crash
   reporter window pops up, close it without sending. Unreal Engine games always show
   one, and the test waits until it is closed.
3. The report opens in your browser. The window then offers to post the result as a
   comment on the pull request you tested. It shows the pull request and the GitHub
   account it will post as, and posts only if you type y. This needs the GitHub CLI,
   signed in as you (one time: winget install --id GitHub.cli, then gh auth login);
   no password or token is stored in this folder. Wrong account? Type n, run
   gh auth switch, then: .\Run-SelfTest.cmd -PostReport "local\selftest\<folder>"
   Either way the same comment (a summary plus a small machine-readable report,
   ingame-report.json) is copied to your clipboard, so you can paste it on the pull
   request or into the chat yourself. The report names the commit and bundle you
   tested, so use the bundle linked in the "Self-test bundle" comment on the pull
   request: it always points at the latest commit. Trusted testers can sign it: see "In-game test reports" in
   CONTRIBUTING.md. If something failed, also attach the newest folder in
   local\selftest (it has the logs; it contains no personal files, but it does show
   your folder names, so only share it with people you trust).


The overlay check (about 5 minutes, then a few questions)
---------------------------------------------------------
Double-click Run-OverlayCheck.cmd and leave keyboard and mouse alone. The game opens with
the FableExt overlay on: a small "FableExt self-test" box in the top-left with a frame
counter. The script then uses the overlay by itself. It minimises the game and brings it
back, opens the F10 menu and the console, types, scrolls, makes the window smaller and
bigger again, and lets go of the right mouse button outside the window. Pictures of the
screen are not saved.

In Cyberpunk 2077 the script then starts the game three more times: with frame generation,
with upscaling and with HDR on, and looks at the overlay again. It writes these into the
game's settings file. Your own settings are kept aside in every kind of run and come back
at the end, also after a run that was cut off. HDR is only checked while it is on in Windows. Many games generate
frames only in the world and not in their menus, so add -Save newest to check that there.

If a check could not run, the game starts once more and the script asks you. Switch back to
the black window with Alt+Tab to read each question and answer it (y/n). The answers go
into the same report. To run without anybody at the PC:
    .\Run-OverlayCheck.cmd -NoQuestions


Gameplay tests
--------------
Run-GameplayTests.cmd (Cyberpunk 2077), Run-GameplayTests-Fable.cmd and
Run-GameplayTests-FH6.cmd (offline only, same firewall rule as below) check what
FableExt knows about the game: health, gold and replaced files. Same preparation as
above. When the game is at its menu, load a save; you have 10 minutes. The rest runs by
itself, and the report says what stopped working since your last good run in that game.
In Cyberpunk and FH6 the health and gold checks say NOT_MAPPED, which is expected.

Checks that change the save are left out unless you add -ThrowawaySave:
    .\Run-GameplayTests-Fable.cmd -ThrowawaySave
This first copies the game's save folder to local\selftest\<run>\save-backup. Turn
Steam Cloud off for the game and load a save you don't mind losing. To go back, close
the game and copy save-backup over the save folder yourself.


Optional checks
---------------
Run these from the black window (open PowerShell in this folder: click the folder's
address bar, type powershell, press Enter). Options go after the .cmd file of the game
(Run-SelfTest-RDR2.cmd, Run-SelfTest-FH6.cmd, ...); running .\selftest.ps1 directly
fails where Windows disables scripts.

- Load straight into a save (better coverage once a world is loaded):
    .\Run-SelfTest.cmd -Save "ManualSave-0"
  (use the name of one of your saves; Cyberpunk keeps them in
   Saved Games\CD Projekt Red\Cyberpunk 2077), or -Save newest for the newest one. Your
  saves are first copied to local\selftest\<run>\save-backup, and the report says if the
  game changed any. Turn Steam Cloud off for the game first.

- Game Pass copy, only if you also have Cyberpunk through PC Game Pass. FableExt must
  refuse to run there:
    .\Run-SelfTest.cmd -Scenario gamepass -GameDir "C:\XboxGames\Cyberpunk 2077\Content"
  (point -GameDir at the folder that contains bin\x64\Cyberpunk2077.exe)

- One scenario only: .\Run-SelfTest.cmd -Scenario full   (or late-boot, crash)


Fable (from Early Access)
-------------------------
- Same preparation: Steam offline, no other mods (ReShade or any DLL loader next to the
  game EXE counts), HDR, frame generation and dynamic resolution off, one save.
- The first launch after an install or update compiles shaders, so a run can take
  longer than with Cyberpunk. The watchdog waits up to 15 minutes for the first frame.
- Until the Fable profile is confirmed, the window lists "values to confirm" before it
  starts. That is expected: the run carries on. If it says it could not pick the game
  EXE, run it again from PowerShell with the EXE it lists, for example:
    .\Run-SelfTest-Fable.cmd -ExeRel "Fable.exe"
- Loading straight into a save (-Save) is not supported for Fable yet.
- Game Pass copy (FableExt must refuse it):
    .\Run-SelfTest-Fable.cmd -Scenario gamepass
  It finds the copy in the Xbox app's XboxGames folder; if not, add
  -GameDir "C:\XboxGames\Fable\Content".


Red Dead Redemption 2
---------------------
Run-SelfTest-RDR2.cmd and Run-OverlayCheck-RDR2.cmd run the same checks in RDR2
(Story Mode only).
- Keep Steam online. With Steam offline the Rockstar Games Launcher can refuse to start
  the game ("couldn't validate the game offline") even after an online sign-in. Steam
  starts the launcher first, and the launcher starts RDR2; sign in to it once
  beforehand. The self-test never starts Red Dead Online.
- RDR2 is slow to close. Between launches the self-test waits until RDR2.exe and
  Steam's PlayRDR2.exe have exited (up to 5 minutes), then 30 seconds more. Don't
  start the game yourself in between.
- At the end of each run the self-test asks RDR2 to close, and RDR2 asks whether you
  want to quit. Confirming is fine but not needed: after 60 seconds the game is closed
  anyway.
- Set the game to DirectX 12: Settings > Graphics > Advanced Settings > Graphics API >
  DirectX 12. The self-test refuses to start on Vulkan.
- No other mods: Backlot (version.dll and the Backlot folder), ScriptHookRDR2
  (dinput8.dll, ScriptHookRDR2.dll), Lenny's Mod Loader (the lml folder, vfs.asi) and
  ReShade all count. Move them out of the game folder for the run.
- RDR2 has no frame generation, so the overlay check skips those questions.
- Loading straight into a save (-Save) and the gamepass scenario are not available.


Forza Horizon 6 (offline only)
------------------------------
FH6 has its own anti-cheat, which FableExt does not recognise, and players have been
banned for modding it. Run it offline only. Run-SelfTest-FH6.cmd refuses to start
unless Windows Firewall blocks the game from the network.

One time, before the first run:
1. Buy the Steam version. Launch it once online with no mods, get past the intro, quit.
2. If it asks for an Xbox sign-in, use a separate Microsoft account, not the one you
   will use for Fable.
3. Turn off Steam Cloud for FH6 (Steam > right-click FH6 > Properties > General), and
   keep test saves separate.
4. Block the game in Windows Firewall. In an administrator PowerShell window, with the
   path of the game EXE in your install (Steam > right-click FH6 > Manage > Browse
   local files):
     New-NetFirewallRule -DisplayName "Forza Horizon 6 offline (FableExt self-test)" -Direction Outbound -Action Block -Profile Any -Program "<install folder>\ForzaHorizon6.exe"
   If the self-test still refuses, it prints the exact command for your install.
5. Switch Steam to offline mode, start FH6 once without mods and check it says it is
   offline.

Then run Run-SelfTest-FH6.cmd or Run-OverlayCheck-FH6.cmd as above. Only run the
self-test and the overlay check; don't play for progression.

Before going online again (for example to take a game update): make sure the
version.dll and FableExtMods folder are gone from the game folder (the self-test
removes them at the end), run Steam's Verify integrity of game files, remove or disable
the firewall rule, then reconnect. Never start FH6 online with the proxy installed.
The self-test refuses -KeepInstalled for FH6 for the same reason.


The two runtimes (Sledgehammer and FableExt's own)
--------------------------------------------------
FableExt boots on Sledgehammer, the runtime that ships. Every .cmd above tests that one:
it installs bin\version.dll and adds one check to each scenario, runtime.sledgehammer,
which fails if FableExt booted on its own plumbing instead.

FableExt's own plumbing stays in the build as a fallback (`[core] runtime = "fablex"`).
If something fails, run the same check on it to see whether Sledgehammer is the cause:
  Run-SelfTest-OwnRuntime.cmd        Run-OverlayCheck-OwnRuntime.cmd        Cyberpunk 2077
  Run-SelfTest-RDR2-OwnRuntime.cmd   Run-OverlayCheck-RDR2-OwnRuntime.cmd   RDR2
  Run-SelfTest-FH6-OwnRuntime.cmd    Run-OverlayCheck-FH6-OwnRuntime.cmd    FH6 (offline only)
They install FableExt's own proxy (bin\fablex\version.dll) and write the runtime switch
into the scratch config. Setup and clean-up are the same as above, including every FH6
precaution. The report names the game as "<game> on FableExt's own runtime". From
PowerShell, add -Runtime fablex to any selftest.ps1 command.

Run Sledgehammer's own standalone self-test (its README) before these. For Cyberpunk
2077 and RDR2 that is its own Run-SelfTest*.cmd. Fable and FH6 are FableExt's games, so
their profiles live here (games\fable.psd1, games\fh6.psd1) and Sledgehammer's harness
reads them from this folder:
  Run-SledgehammerHarness-Fable.cmd   Fable
  Run-SledgehammerHarness-FH6.cmd     FH6 (offline only, same precautions as above)
They need Sledgehammer's self-test bundle (sledgehammer-selftest-win64.zip from
https://github.com/fallenclocks/sledgehammer/releases/tag/selftest-latest) extracted
next to this folder as sledgehammer-selftest, for example
Documents\sledgehammer-selftest beside Documents\fable-ext-selftest, or the
SLEDGEHAMMER_SELFTEST environment variable set to where it is. Results go to
local\sledgehammer-selftest here. The Sledgehammer = @{ ... } entry in a profile holds
the values only Sledgehammer's harness reads.

If something goes wrong
-----------------------
- "Windows blocked ..." or "Access is denied" on a FableExt file: Windows Security flagged
  it. FableExt loads itself into the game the same way many mods do, and the test files
  are not code-signed yet, so antivirus can mistake them for malware. Open Windows
  Security > Virus & threat protection > Protection history, pick the FableExt entry and
  choose Allow on device. Then delete the extracted folder and extract the zip again.
- "Could not confirm Steam is offline": a reminder only, the test carries on. If the
  Steam menu shows "Go Online", Steam is offline and you can ignore it.
- "Other mods are installed": purge in Vortex or switch to an empty profile.
- "Another mod already uses version.dll": that is almost always Cyber Engine Tweaks;
  purge it in Vortex.
- The game stays open for more than 15 minutes: close it normally; the report still
  gets written and the files are still removed.
- Afterwards, to play with your mods again: switch Vortex back to your normal profile
  (or Deploy) and turn Steam back online.


Release-day recon (and the drill)
---------------------------------
Run-Recon-Fable.cmd is the release-day run for Fable: it finds the build, reads the
EXE's imports, surveys the install (archives, encryption, meshes, middleware),
proves the address-library tools on the EXE, searches for the save, load and
world-loaded functions, then runs the self-test. Every step is timed.

Run-ReconDrill.cmd is the same on Cyberpunk 2077, to rehearse it before release.
Same setup as the self-test (Steam offline, no mods). Add -SkipSelfTest for a quick
two-minute run without starting the game.

Output goes to local\recon\<run>\:
  recon-summary.md   safe to paste (on the clipboard after the run)
  candidates.md      the game's own strings and addresses: keep it on this PC
See the Release-Day Runbook page in the docs for what to do with them.
