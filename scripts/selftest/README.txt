FableExt self-test (Cyberpunk 2077 stand-in, and Fable from Early Access)
=========================================================================

Until Fable is out, the test game is Cyberpunk 2077: use Run-SelfTest.cmd and
Run-OverlayCheck.cmd. From Fable's Early Access (Feb 18 2027) use
Run-SelfTest-Fable.cmd and Run-OverlayCheck-Fable.cmd instead; the steps below are the
same, and the "Fable" section near the end lists what differs.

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
1. Steam: open Steam, then Steam menu > Go Offline. Keep Steam open.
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
4. The zip: if Windows downloaded it from a browser, right-click the zip > Properties >
   tick "Unblock" > OK, before extracting. Extract the whole zip to a normal folder
   such as Documents\fable-ext-selftest (not inside the game folder).


Run it
------
1. Double-click Run-SelfTest.cmd.
   If Windows shows "Windows protected your PC", click "More info" > "Run anyway".
2. Leave the PC alone until the window says Done. The game will open and close by
   itself up to four times (once more if a run crashes).
   During the crash run the game is crashed on purpose. If Cyberpunk's own crash
   reporter window pops up, close it without sending.
3. The report opens in your browser. The window then offers to post the result as a
   comment on the pull request you tested. It shows the pull request and the GitHub
   account it will post as, and posts only if you type y. This needs the GitHub CLI,
   signed in as you (one time: winget install --id GitHub.cli, then gh auth login);
   no password or token is stored in this folder. Wrong account? Type n, run
   gh auth switch, then: .\selftest.ps1 -PostReport "local\selftest\<folder>"
   Either way the same comment (a summary plus a small machine-readable report,
   ingame-report.json) is copied to your clipboard, so you can paste it on the pull
   request or into the chat yourself. The report names the commit and bundle you
   tested, so use the bundle linked in the "Self-test bundle" comment on the pull
   request: it always points at the latest commit. Trusted testers can sign it: see "In-game test reports" in
   CONTRIBUTING.md. If something failed, also attach the newest folder in
   local\selftest (it has the logs; it contains no personal files, but it does show
   your folder names, so only share it with people you trust).


The overlay check (needs you watching, about 5 minutes)
-------------------------------------------------------
Double-click Run-OverlayCheck.cmd. The game opens with the FableExt overlay on: a small
"FableExt self-test" box in the top-left with a frame counter. Leave the game running,
switch back to the black window with Alt+Tab and answer the questions (y/n). It will
ask you to turn AMD FSR frame generation on and off in the game's graphics settings
while the game runs. It then asks you to try the in-game console: press the key left
of 1 (` or ~), type help and press Enter, use the Up arrow, move the mouse over it, and
close it with Escape. The answers go into the same kind of report.


Optional checks
---------------
Run these from the black window (open PowerShell in this folder: click the folder's
address bar, type powershell, press Enter):

- Load straight into a save (better coverage once a world is loaded):
    .\selftest.ps1 -Save "ManualSave-0"
  (use the name of one of your saves; Cyberpunk keeps them in
   Saved Games\CD Projekt Red\Cyberpunk 2077)

- Game Pass copy, only if you also have Cyberpunk through PC Game Pass. FableExt must
  refuse to run there:
    .\selftest.ps1 -Scenario gamepass -GameDir "C:\XboxGames\Cyberpunk 2077\Content"
  (point -GameDir at the folder that contains bin\x64\Cyberpunk2077.exe)

- One scenario only: .\selftest.ps1 -Scenario full   (or late-boot, crash)


Fable (from Early Access)
-------------------------
- Same preparation: Steam offline, no other mods (ReShade or any DLL loader next to the
  game EXE counts), HDR, frame generation and dynamic resolution off, one save.
- The first launch after an install or update compiles shaders, so a run can take
  longer than with Cyberpunk. The watchdog waits up to 15 minutes for the first frame.
- Until the Fable profile is confirmed, the window lists "values to confirm" before it
  starts. That is expected: the run carries on. If it says it could not pick the game
  EXE, run it again from PowerShell with the EXE it lists, for example:
    .\selftest.ps1 -Game fable -ExeRel "Fable.exe"
- Loading straight into a save (-Save) is not supported for Fable yet.
- Game Pass copy (FableExt must refuse it):
    .\selftest.ps1 -Game fable -Scenario gamepass
  It finds the copy in the Xbox app's XboxGames folder; if not, add
  -GameDir "C:\XboxGames\Fable\Content".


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
